//! The gameplay & inventory button guide (`gameplay_guide.rs` resolves the rows and places them;
//! this module reads the live facts strictly through `ClientHost` and draws the rows via
//! `GuiCanvas`).
use crate::canvas_kit::{self, HintLook, HintRow, HintSide, Plate};
use crate::craft;
use crate::gamepad::{GuideDetail, PadSettings, Rect};
use crate::gameplay_guide::{self, Active, Facts, MenuFacts, Row, Target, Under, Verb};
use crate::pad_glyph::{Glyph, Glyphs};
use mod_api::{
    BlockFace, BlockMetadata, ClientHost, CrosshairTarget, GuiCanvas, HostBlockStates, HudMode,
    ItemStack, JavaString, ScreenView, Tag, UseAnimation,
};
use serde_json::{Value, json};

/// Vanilla HUD layers whose clipped bounds the gameplay guide avoids.
const HUD_OBSTACLE_LAYERS: &[&str] = &[
    "minecraft:hotbar",
    "minecraft:player_health",
    "minecraft:armor_level",
    "minecraft:food_level",
    "minecraft:air_level",
    "minecraft:vehicle_health",
    "minecraft:experience_bar",
    "minecraft:contextual_info_bar",
    "minecraft:effects",
    "minecraft:boss_overlay",
    "minecraft:chat",
    "minecraft:scoreboard_sidebar",
    "minecraft:subtitles",
    "minecraft:overlay_message",
    "minecraft:title",
];

/// A row as last drawn, for `/pad status`.
pub(crate) struct Shown {
    pub(crate) left: bool,
    pub(crate) row: Row,
    pub(crate) rect: Rect,
}

/// Cached guide state across frames.
#[derive(Default)]
pub(crate) struct GuideState {
    facts: Option<(u64, Facts)>,
    pub(crate) shown: Vec<Shown>,
    last_view: Option<[f32; 2]>,
}

/// `ItemStack.get(EQUIPPABLE)` for the guide: stack component patch, else item default.
fn guide_equippable(host: &dyn ClientHost, stack: &ItemStack) -> Option<(String, bool)> {
    if let Some(components) = stack.components() {
        let nbt = components.as_nbt();
        if nbt
            .get(&JavaString::from("!minecraft:equippable"))
            .is_some()
        {
            return None;
        }
        if let Some(tag) = nbt.get(&JavaString::from("minecraft:equippable")) {
            return parse_equippable_tag(tag);
        }
    }
    let default = host.item_default_component(stack.item(), "minecraft:equippable")?;
    parse_equippable_tag(&default)
}

fn parse_equippable_tag(tag: &Tag) -> Option<(String, bool)> {
    let Tag::Compound(c) = tag else {
        return None;
    };
    let slot = match c.get(&JavaString::from("slot")) {
        Some(Tag::String(s)) => s.to_string_lossy(),
        _ => return None,
    };
    let swappable = match c.get(&JavaString::from("swappable")) {
        Some(Tag::Byte(b)) => *b != 0,
        _ => true,
    };
    Some((slot, swappable))
}

fn face_from_normal(n: [i32; 3]) -> BlockFace {
    match n {
        [0, -1, 0] => BlockFace::Down,
        [0, 1, 0] => BlockFace::Up,
        [0, 0, -1] => BlockFace::North,
        [0, 0, 1] => BlockFace::South,
        [-1, 0, 0] => BlockFace::West,
        _ => BlockFace::East,
    }
}

fn block_opens_menu(name: &str, has_book: bool) -> bool {
    matches!(
        name,
        "minecraft:chest"
            | "minecraft:trapped_chest"
            | "minecraft:barrel"
            | "minecraft:crafting_table"
            | "minecraft:furnace"
            | "minecraft:blast_furnace"
            | "minecraft:smoker"
            | "minecraft:hopper"
            | "minecraft:dispenser"
            | "minecraft:dropper"
            | "minecraft:brewing_stand"
            | "minecraft:anvil"
            | "minecraft:chipped_anvil"
            | "minecraft:damaged_anvil"
            | "minecraft:enchanting_table"
            | "minecraft:beacon"
            | "minecraft:loom"
            | "minecraft:cartography_table"
            | "minecraft:grindstone"
            | "minecraft:smithing_table"
            | "minecraft:stonecutter"
            | "minecraft:crafter"
            | "minecraft:shulker_box"
    ) || (name == "minecraft:lectern" && has_book)
        || name.ends_with("_shulker_box")
        || (name.ends_with("_chest") && name != "minecraft:ender_chest")
}

fn block_takes_click(name: &str, powered: bool) -> bool {
    if name.ends_with("_button") {
        return !powered;
    }
    name.ends_with("_door")
        || name.ends_with("_trapdoor")
        || name.ends_with("_fence_gate")
        || name.ends_with("_bed")
        || name.ends_with("_sign")
        || name.ends_with("_hanging_sign")
        || name.ends_with("candle_cake")
        || matches!(
            name,
            "minecraft:lever"
                | "minecraft:bell"
                | "minecraft:note_block"
                | "minecraft:repeater"
                | "minecraft:comparator"
                | "minecraft:daylight_detector"
                | "minecraft:jukebox"
                | "minecraft:composter"
                | "minecraft:respawn_anchor"
                | "minecraft:cake"
                | "minecraft:dragon_egg"
                | "minecraft:cauldron"
                | "minecraft:water_cauldron"
                | "minecraft:lava_cauldron"
                | "minecraft:powder_snow_cauldron"
                | "minecraft:sweet_berry_bush"
                | "minecraft:cave_vines"
                | "minecraft:cave_vines_plant"
                | "minecraft:beehive"
                | "minecraft:bee_nest"
                | "minecraft:campfire"
                | "minecraft:soul_campfire"
                | "minecraft:decorated_pot"
        )
}

fn is_fluid_bucket(id: &str) -> bool {
    id != "bucket"
        && (id.ends_with("_bucket")
            || matches!(
                id,
                "water_bucket" | "lava_bucket" | "powder_snow_bucket" | "milk_bucket"
            ))
}

impl GuideState {
    pub(crate) fn clear_shown(&mut self) {
        self.shown.clear();
    }

    /// Draw the in-world gameplay guide during `render_gui_post`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_gameplay(
        &mut self,
        canvas: &mut dyn GuiCanvas,
        host: &dyn ClientHost,
        settings: &PadSettings,
        glyphs: Glyphs,
        in_use: bool,
        keyboard_took_over: bool,
        radial_shown: bool,
        osk_open: bool,
        tick: u64,
    ) {
        self.shown.clear();
        if !settings.enabled
            || settings.guide_detail == GuideDetail::Off
            || !in_use
            || keyboard_took_over
            || radial_shown
            || osk_open
            || host.hud_mode() != HudMode::AllVisible
            || host.observed_screen_id().is_some()
            || !host.playing()
            || host.debug_overlay_visible()
        {
            return;
        }
        let Some(player) = host.local_player() else {
            return;
        };
        if player
            .body(host)
            .and_then(|b| host.living(b.entity()))
            .and_then(|l| l.is_sleeping(host))
            .unwrap_or(false)
        {
            return;
        }
        let facts = match self.facts {
            Some((t, f)) if t == tick => f,
            _ => {
                let f = compute_gameplay_facts(host, settings);
                self.facts = Some((tick, f));
                f
            }
        };
        let guide = gameplay_guide::resolve(&facts, settings).at_detail(settings.guide_detail);
        let mut taken = Vec::new();
        for layer in HUD_OBSTACLE_LAYERS {
            if let Ok(Some(rect)) = host.hud_layer_bounds(layer)
                && rect[2] > 0.0
                && rect[3] > 0.0
            {
                taken.push(rect);
            }
        }
        self.draw_columns(canvas, host, settings, glyphs, false, &guide, &mut taken);
    }

    /// Draw the inventory/creative guide during `screen_render_post`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_menu(
        &mut self,
        canvas: &mut dyn GuiCanvas,
        host: &dyn ClientHost,
        screen: &ScreenView<'_>,
        settings: &PadSettings,
        glyphs: Glyphs,
        in_use: bool,
        keyboard_took_over: bool,
        osk_open: bool,
    ) {
        if !matches!(screen.id, "inventory" | "creative") {
            return;
        }
        self.shown.clear();
        if !settings.enabled
            || settings.guide_detail == GuideDetail::Off
            || !in_use
            || keyboard_took_over
            || osk_open
        {
            return;
        }
        let facts = compute_menu_facts(host, screen, settings, in_use);
        let guide = gameplay_guide::resolve_menu(&facts).at_detail(settings.guide_detail);
        let mut taken = Vec::new();
        if screen.rect[2] > 0.0 && screen.rect[3] > 0.0 {
            let [vw, vh] = canvas.size();
            if screen.rect[2] * screen.rect[3] < vw * vh * 0.9 {
                taken.push(screen.rect);
            }
        }
        for region in screen.regions {
            if region.rect[2] > 0.0 && region.rect[3] > 0.0 {
                taken.push(region.rect);
            }
        }
        self.draw_columns(canvas, host, settings, glyphs, true, &guide, &mut taken);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_columns(
        &mut self,
        canvas: &mut dyn GuiCanvas,
        host: &dyn ClientHost,
        settings: &PadSettings,
        glyphs: Glyphs,
        up: bool,
        guide: &gameplay_guide::Guide,
        taken: &mut Vec<Rect>,
    ) {
        let [w, h] = canvas.size();
        self.last_view = Some([w, h]);
        let right = gameplay_guide::row_room(w);
        let widest = self.draw_column(
            canvas,
            host,
            settings,
            glyphs,
            false,
            up,
            &guide.right,
            taken,
            right,
        );
        let left = gameplay_guide::left_room(w, widest);
        self.draw_column(
            canvas,
            host,
            settings,
            glyphs,
            true,
            up,
            &guide.left,
            taken,
            left,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_column(
        &mut self,
        canvas: &mut dyn GuiCanvas,
        host: &dyn ClientHost,
        settings: &PadSettings,
        glyphs: Glyphs,
        left: bool,
        up: bool,
        rows: &[Row],
        taken: &mut Vec<Rect>,
        room: f32,
    ) -> f32 {
        let hints: Vec<HintRow> = rows
            .iter()
            .map(|r| {
                let with = r.with.and_then(|w| Glyph::of(w, settings, glyphs));
                let row_glyphs = with.into_iter().chain(Glyph::of(r.of, settings, glyphs));
                HintRow::new(row_glyphs, canvas_kit::tr(host, r.caption))
            })
            .collect();
        let look = HintLook {
            side: if left {
                HintSide::Leading
            } else {
                HintSide::Trailing
            },
            ..canvas_kit::GUIDE_LOOK
        };
        let measure = |s: &str| canvas_kit::text_width(host, s);
        let widths: Vec<f32> = hints
            .iter()
            .map(|h| canvas_kit::plated_width(h, &look, &measure))
            .collect();
        let view = canvas.size();
        let places = if up {
            gameplay_guide::place_column_up(view, left, &widths, room, taken)
        } else {
            gameplay_guide::place_column(view, left, &widths, room, taken)
        };
        let alpha = (host.gui_options().background_color(0.4) >> 24) as u8;
        let mut widest = 0.0_f32;
        for ((row, line), place) in rows.iter().zip(&hints).zip(places) {
            let Some(rect) = place else {
                continue;
            };
            let line = line.fitted(&look, rect[2] - canvas_kit::HINT_PAD, &measure);
            let [x, y, w, h] = rect;
            let shown = canvas_kit::plated_width(&line, &look, &measure);
            let x = if left { x } else { x + w - shown };
            let plate = Plate::Backing { alpha };
            canvas_kit::draw_plated(canvas, &line, &look, plate, [x, y, shown, h], 1.0, &measure);
            widest = widest.max(rect[2]);
            self.shown.push(Shown {
                left,
                row: *row,
                rect,
            });
        }
        widest
    }

    pub(crate) fn status(&self, settings: &PadSettings, glyphs: Glyphs) -> Value {
        let column = |left: bool| -> Vec<Value> {
            self.shown
                .iter()
                .filter(|s| s.left == left)
                .map(|s| {
                    json!({
                        "with": s.row.with.and_then(|w| w.button(settings)).map(|b| b.name()),
                        "button": s.row.of.button(settings).map(|b| b.name()),
                        "label": Glyph::of(s.row.of, settings, glyphs).map(|g| g.label()),
                        "caption": s.row.caption,
                        "rect": s.rect,
                    })
                })
                .collect()
        };
        json!({
            "left": column(true),
            "right": column(false),
            "view": self.last_view,
        })
    }
}

fn compute_menu_facts(
    host: &dyn ClientHost,
    screen: &ScreenView<'_>,
    settings: &PadSettings,
    in_use: bool,
) -> MenuFacts {
    let creative = screen.id == "creative";
    let spectator = host
        .local_player()
        .and_then(|p| p.is_spectator(host))
        .unwrap_or(false);
    let menu = host.local_player().and_then(|p| p.container_menu(host));
    let carried = menu.and_then(|m| m.carried(host)).flatten();
    let rb = host.recipe_book();
    let book = rb.as_ref().is_some_and(|b| b.visible);
    let under = if creative || spectator {
        Under::Nothing
    } else if let Some(entry) = rb.as_ref().and_then(|b| b.hovered.as_ref()) {
        Under::Recipe {
            direct_craft: craft::direct_craft_usable(host, settings, in_use),
            alternatives: entry.alternatives > 1,
        }
    } else if let Some(menu) = menu
        && let Some(boxes) = menu.slot_boxes(host)
    {
        let cur = host.cursor();
        let hovered_idx = boxes.iter().enumerate().find_map(|(i, b)| {
            let [x, y, w, h] = (*b)?;
            (cur[0] >= x && cur[0] < x + w && cur[1] >= y && cur[1] < y + h).then_some(i)
        });
        if let Some(slot_idx) = hovered_idx {
            let stack = host
                .screen_hovered_stack()
                .or_else(|| menu.slot(host, slot_idx).flatten());
            let same = match (&stack, &carried) {
                (Some(a), Some(b)) => a.same_item(b) && a.same_components(b),
                _ => false,
            };
            let menu_kind = menu.kind(host).flatten();
            let result = match menu_kind.as_deref() {
                None | Some("minecraft:crafting") => slot_idx == 0,
                Some("minecraft:furnace" | "minecraft:blast_furnace" | "minecraft:smoker") => {
                    slot_idx == 2
                }
                _ => false,
            };
            let accepts = match (&carried, &stack) {
                (Some(c), Some(s)) if s.same_item(c) && s.same_components(c) => {
                    let max = host.max_stack_size(c.item()).unwrap_or(64);
                    s.count() < max
                }
                _ => true,
            };
            Under::Slot {
                item: stack.is_some(),
                same,
                result,
                accepts,
            }
        } else {
            Under::Nothing
        }
    } else {
        Under::Nothing
    };
    MenuFacts {
        under,
        carrying: carried.is_some(),
        book,
        tabs: creative,
    }
}

fn compute_gameplay_facts(host: &dyn ClientHost, settings: &PadSettings) -> Facts {
    let Some(player) = host.local_player() else {
        return Facts::default();
    };
    let Some(body) = player.body(host) else {
        return Facts::default();
    };
    let entity = body.entity();
    let living = host.living(entity);
    let spectator = player.is_spectator(host).unwrap_or(false);
    let creative = player.is_creative(host).unwrap_or(false);
    let may_build = player.may_build(host).unwrap_or(!spectator);
    let may_fly = player.may_fly(host).unwrap_or(creative);
    let flying = player.abilities(host).is_some_and(|a| a.flying);
    let sneaking = host
        .vanilla_key_mapping("key.sneak")
        .and_then(|m| m.is_down(host))
        .unwrap_or(false);
    let latching = settings.toggle_sneak || host.input_options().toggle_crouch;
    let secondary_use = player.is_secondary_use_active(host).unwrap_or(sneaking);
    let riding = entity.is_passenger(host).unwrap_or(false);
    let vehicle = entity.vehicle(host);
    let vehicle_jumps = host.jumpable_vehicle().is_some();
    let on_ground = entity.on_ground(host).unwrap_or(true);
    let in_water = entity.is_in_water(host).unwrap_or(false);
    let sprinting = entity.is_sprinting(host).unwrap_or(false);
    let crouching = entity.pose(host) == Some("crouching");
    let gliding = living.and_then(|l| l.is_gliding(host)).unwrap_or(false);
    let blind = host
        .effect_key("minecraft:blindness")
        .is_some_and(|k| living.is_some_and(|l| l.potion_affected(host, k)));
    let has_enough_food = player.has_enough_food(host).unwrap_or(true);

    let selected = player.selected_slot(host).unwrap_or(0) as u32;
    let mut main_stack: Option<ItemStack> = None;
    let mut off_stack: Option<ItemStack> = None;
    let mut glider_worn = false;
    let mut inv_stacks: Vec<ItemStack> = Vec::new();
    let _ = player.with_inventory(host, |inv| {
        main_stack = inv.get(selected).and_then(|v| v.project());
        off_stack = inv.get(40).and_then(|v| v.project());
        if let Some(chest) = inv.get(38).and_then(|v| v.project()) {
            glider_worn = host
                .item_default_component(chest.item(), "minecraft:glider")
                .is_some();
        }
        for i in 0..36 {
            if let Some(s) = inv.get(i).and_then(|v| v.project()) {
                inv_stacks.push(s);
            }
        }
    });

    let using = host.local_item_use().map(|u| {
        let active_stack = match u.hand {
            mod_api::Hand::Main => main_stack.as_ref(),
            mod_api::Hand::Off => off_stack.as_ref(),
        };
        match active_stack.and_then(|s| s.item().id(host)) {
            Some("minecraft:bow") => Active::Shoot,
            Some("minecraft:trident") => Active::Throw,
            _ => Active::Stop,
        }
    });

    let level = host.level(host.dimension());
    let can_pick_stack = |stack: &ItemStack| -> bool {
        creative
            || inv_stacks
                .iter()
                .any(|s| s.same_item(stack) && s.same_components(stack))
    };

    let mut block_hit: Option<([i32; 3], BlockFace)> = None;
    let mut swallowed = false;
    let (target, can_pick) = match host.crosshair_target() {
        Some(CrosshairTarget::Entity {
            entity: target_e, ..
        }) => {
            let kind_owned = target_e
                .kind(host)
                .and_then(|k| k.id(host))
                .map(|r| r.as_str().to_owned())
                .unwrap_or_default();
            let kind = kind_owned.as_str();
            let takes = if spectator {
                None
            } else if kind.ends_with("_boat")
                || kind.ends_with("_raft")
                || kind == "minecraft:minecart"
            {
                if kind.contains("chest") && (sneaking || riding) {
                    Some(Verb::Open)
                } else if !sneaking && !riding {
                    Some(Verb::Ride)
                } else {
                    None
                }
            } else if matches!(
                kind,
                "minecraft:chest_minecart" | "minecraft:hopper_minecart"
            ) {
                Some(Verb::Open)
            } else if matches!(kind, "minecraft:villager" | "minecraft:wandering_trader") {
                Some(Verb::Trade)
            } else if matches!(
                kind,
                "minecraft:horse"
                    | "minecraft:donkey"
                    | "minecraft:mule"
                    | "minecraft:camel"
                    | "minecraft:llama"
                    | "minecraft:trader_llama"
            ) {
                Some(Verb::Ride)
            } else if matches!(kind, "minecraft:painting" | "minecraft:player") {
                None
            } else {
                Some(Verb::Use)
            };
            (
                Target::Entity {
                    attackable: !spectator,
                    takes,
                },
                creative,
            )
        }
        Some(CrosshairTarget::Block { pos, state, hit }) => {
            let bp = [pos.x, pos.y, pos.z];
            let face = face_from_normal(hit.face);
            block_hit = Some((bp, face));
            let name = state.block().id(host).unwrap_or("");
            let has_book = host
                .block_states()
                .property(state, "has_book")
                .ok()
                .flatten()
                == Some("true");
            let powered = host
                .block_states()
                .property(state, "powered")
                .ok()
                .flatten()
                == Some("true");
            let holding_book = main_stack.as_ref().is_some_and(|s| {
                matches!(
                    s.item().id(host),
                    Some("minecraft:written_book" | "minecraft:writable_book")
                )
            });
            let block_swallows = (name == "minecraft:lectern" && !has_book && !holding_book)
                || (name.ends_with("_button") && powered)
                || matches!(
                    name,
                    "minecraft:nether_portal"
                        | "minecraft:end_gateway"
                        | "minecraft:flower_pot"
                        | "minecraft:chiseled_bookshelf"
                );
            let opens = block_opens_menu(name, has_book);
            let ender_covered = name == "minecraft:ender_chest"
                && level
                    .and_then(|lvl| lvl.block_state(host, [bp[0], bp[1] + 1, bp[2]]))
                    .and_then(|above| host.block_states().is_redstone_conductor(above))
                    .unwrap_or(false);
            let takes = if spectator {
                opens.then_some(Verb::Open)
            } else if secondary_use && (main_stack.is_some() || off_stack.is_some()) {
                None
            } else if opens || (name == "minecraft:ender_chest" && !ender_covered) {
                Some(Verb::Open)
            } else if block_swallows {
                swallowed = true;
                None
            } else if block_takes_click(name, powered) {
                swallowed = true;
                Some(Verb::Use)
            } else {
                None
            };
            let breakable = !spectator
                && (creative || host.block_states().destroy_speed(state).unwrap_or(0.0) >= 0.0);
            let picked = !spectator
                && level
                    .and_then(|lvl| player.clone_item_stack(host, lvl, bp, false))
                    .is_some_and(|s| can_pick_stack(&s));
            (Target::Block { breakable, takes }, picked)
        }
        None | Some(_) => (Target::None, false),
    };

    let item_use = if !spectator && !swallowed {
        let mut found = None;
        for stack in [main_stack.as_ref(), off_stack.as_ref()]
            .into_iter()
            .flatten()
        {
            if let Some(verb) = item_use_verb(
                host,
                player,
                entity,
                level,
                vehicle,
                stack,
                &inv_stacks,
                block_hit,
                creative,
                may_build,
                gliding,
                in_water,
            ) {
                found = Some(verb);
                break;
            }
        }
        found
    } else {
        None
    };

    Facts {
        spectator,
        target,
        item_use,
        can_pick,
        using,
        hands_busy: false,
        riding,
        vehicle_jumps,
        on_ground,
        in_water,
        flying,
        may_fly,
        gliding,
        can_glide: glider_worn && !on_ground && !gliding && !in_water && !riding,
        sneak_latched: sneaking && latching,
        can_sprint: !sprinting
            && !riding
            && !gliding
            && !crouching
            && !blind
            && using.is_none()
            && (may_fly || has_enough_food),
        main_hand_item: main_stack.is_some(),
        off_hand_item: off_stack.is_some(),
    }
}

#[allow(clippy::too_many_arguments)]
fn item_use_verb(
    host: &dyn ClientHost,
    player: mod_api::PlayerRef,
    entity: mod_api::EntityRef,
    level: Option<mod_api::LevelRef>,
    vehicle: Option<mod_api::EntityRef>,
    stack: &ItemStack,
    inv: &[ItemStack],
    block_hit: Option<([i32; 3], BlockFace)>,
    creative: bool,
    may_build: bool,
    gliding: bool,
    in_water: bool,
) -> Option<Verb> {
    let group = host.item_cooldown_group(stack);
    if player.has_item_cooldown(host, &group).unwrap_or(false) {
        return None;
    }
    let full_id = stack.item().id(host)?;
    let id = full_id.strip_prefix("minecraft:").unwrap_or(full_id);

    if let Some((pos, face)) = block_hit {
        let can_use_at = may_build
            || player
                .may_use_item_at(host, pos, face, stack)
                .unwrap_or(false);
        if can_use_at {
            if host.item_block(stack.item()).is_some() {
                return Some(Verb::Place);
            }
            if is_fluid_bucket(id)
                || id.ends_with("_boat")
                || id.ends_with("_raft")
                || id.ends_with("_spawn_egg")
            {
                return Some(Verb::Place);
            }
            if id == "firework_rocket" && !gliding {
                return Some(Verb::Use);
            }
        }
    }

    let has_ammo = || -> bool {
        creative
            || inv.iter().any(|s| {
                s.item().id(host).is_some_and(|i| {
                    matches!(
                        i,
                        "minecraft:arrow" | "minecraft:spectral_arrow" | "minecraft:tipped_arrow"
                    ) || (id == "crossbow" && i == "minecraft:firework_rocket")
                })
            })
    };

    let vehicle_kind = vehicle
        .and_then(|v| v.kind(host))
        .and_then(|k| k.id(host))
        .map(|r| r.as_str().to_owned());

    Some(match id {
        "firework_rocket" if gliding => Verb::Boost,
        "carrot_on_a_stick" => {
            if vehicle_kind.as_deref() == Some("minecraft:pig") {
                Verb::Boost
            } else {
                return None;
            }
        }
        "warped_fungus_on_a_stick" => {
            if vehicle_kind.as_deref() == Some("minecraft:strider") {
                Verb::Boost
            } else {
                return None;
            }
        }
        "bow" => {
            if !has_ammo() {
                return None;
            }
            Verb::Shoot
        }
        "crossbow" => {
            let charged = stack
                .components()
                .and_then(|c| {
                    c.as_nbt()
                        .get(&JavaString::from("minecraft:charged_projectiles"))
                })
                .is_some_and(|t| matches!(t, Tag::List(l) if !l.is_empty()));
            if charged {
                Verb::Shoot
            } else if has_ammo() {
                Verb::Load
            } else {
                return None;
            }
        }
        "trident" => {
            let max_dmg = host.max_damage(stack.item()).unwrap_or(250);
            if stack.damage() >= max_dmg.saturating_sub(1) {
                return None;
            }
            let riptide = stack
                .components()
                .and_then(|c| c.as_nbt().get(&JavaString::from("minecraft:enchantments")))
                .is_some_and(|t| {
                    matches!(
                        t,
                        Tag::Compound(m) if m.get(&JavaString::from("minecraft:riptide")).is_some()
                    )
                });
            if riptide {
                let wet = in_water
                    || level.is_some_and(|lvl| {
                        entity
                            .block_position(host)
                            .and_then(|bp| lvl.is_raining_at(host, bp))
                            .unwrap_or(false)
                    });
                if !wet {
                    return None;
                }
            }
            Verb::Throw
        }
        "snowball" | "egg" | "blue_egg" | "brown_egg" | "ender_pearl" | "ender_eye"
        | "wind_charge" | "splash_potion" | "lingering_potion" | "experience_bottle" => Verb::Throw,
        "fishing_rod" => Verb::Fish,
        "spyglass" => Verb::Zoom,
        "bucket" | "glass_bottle" => return None,
        _ if id.ends_with("_boat") || id.ends_with("_raft") || is_fluid_bucket(id) => return None,
        _ if host
            .item_default_component(stack.item(), "minecraft:blocks_attacks")
            .is_some() =>
        {
            Verb::Raise
        }
        _ if host
            .item_default_component(stack.item(), "minecraft:consumable")
            .is_some() =>
        {
            if let Some(food) = host.item_default_component(stack.item(), "minecraft:food") {
                let always = matches!(
                    food,
                    Tag::Compound(ref c)
                        if matches!(
                            c.get(&JavaString::from("can_always_eat")),
                            Some(Tag::Byte(b)) if *b != 0
                        )
                );
                if !player.can_eat(host, always).unwrap_or(true) {
                    return None;
                }
            }
            match stack.use_animation(host) {
                UseAnimation::Eat => Verb::Eat,
                UseAnimation::Drink => Verb::Drink,
                _ => Verb::Use,
            }
        }
        _ if guide_equippable(host, stack).is_some_and(|(slot, swappable)| {
            swappable && matches!(slot.as_str(), "head" | "chest" | "legs" | "feet")
        }) =>
        {
            Verb::Equip
        }
        _ => return None,
    })
}
