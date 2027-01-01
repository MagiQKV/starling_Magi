//! Common command types and data-only helpers shared by server and client modules.
pub use super::chat_common::PLAYER_NAME;
pub use sunrise_command::CommandError;
pub use sunrise_core::{
    geometry::Vec3,
    mth::wrap_degrees_f32 as wrap_degrees,
    nbt::Tag,
    version::{BUILD_TIME, DATA_VERSION, STABLE, VANILLA_VERSION, VERSION_ID},
};
pub use sunrise_game_data::text::{self, Style, Text};
pub use sunrise_items::items::ItemStack;

pub use sunrise_level::containers::BlockEntity;
use sunrise_sim::store::family::Family;
pub use sunrise_sim::{lan::guest::Guest, save};

pub type R<T> = Result<T, CommandError>;

type LevelStore =
    sunrise_sim::store::entity_store::EntityStore<sunrise_sim::store::occupant::ServerOccupant>;

/// The store key of the live entity wire id `id` names in `store`.
pub fn entity_key_of(store: &LevelStore, id: u32) -> Option<sunrise_sim::store::key::EntityKey> {
    store.by_id(mod_api::EntityId::new(id)?)?.entity_key()
}

/// The UUID of the live entity wire id `id` names in `store`.
pub fn entity_uuid_of(store: &LevelStore, id: u32) -> Option<[i32; 4]> {
    store.base(entity_key_of(store, id)?).map(|base| base.uuid)
}

/// The wire id of the live entity `key` names in `store`.
pub fn entity_id_of(store: &LevelStore, key: sunrise_sim::store::key::EntityKey) -> Option<u32> {
    store.base(key).map(|base| base.id.get())
}

/// The body wire id `id` holds in `column`; none when it is another family or not live.
pub fn body_by_id<'a, T>(
    store: &LevelStore,
    column: &'a sunrise_sim::store::column::SlotColumn<T>,
    id: u32,
) -> Option<&'a T> {
    column.get(entity_key_of(store, id)?)
}

/// Mutable form of [`body_by_id`].
pub fn body_by_id_mut<'a, T>(
    store: &LevelStore,
    column: &'a mut sunrise_sim::store::column::SlotColumn<T>,
    id: u32,
) -> Option<&'a mut T> {
    column.get_mut(entity_key_of(store, id)?)
}

/// An entity a selector found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    /// The player in place: the host's, or the guest whose turn it is.
    Player,
    /// Another player of a hosted world or server: a guest by connection.
    Guest(u32),
    Mob(u32),
    Item(u32),
    /// An experience orb, by its entity id.
    Orb(u32),
    /// A projectile, by its entity id.
    Projectile(u32),
    Stand(u32),
    Frame(u32),
    Painting(u32),
    Boat(u32),
    Cart(u32),
    /// An entity of a type Sunrise does not simulate (markers, displays, interactions...).
    Other(u32),
    /// Active evoker fangs, including command-loaded ones.
    Fangs(u32),
    /// An End crystal, by its entity id (`minecraft:end_crystal`).
    Crystal(u32),
    /// The Ender Dragon, by its entity id (`minecraft:ender_dragon`).
    Dragon(u32),
    /// One of the dragon's eight `EnderDragonPart`s, by its own entity id.
    DragonPart(u32),
    /// A primed TNT, by its entity id (`minecraft:tnt`).
    Tnt(u32),
    /// A cushion, by its entity id (`minecraft:cushion`).
    Cushion(u32),
    /// A falling block, by its entity id (`minecraft:falling_block`).
    Falling(u32),
    /// A firework rocket, by its entity id (`minecraft:firework_rocket`).
    Rocket(u32),
    /// A thrown trident, by its entity id (`minecraft:trident`).
    Trident(u32),
    /// An ominous item spawner, by its entity id (`minecraft:ominous_item_spawner`).
    Spawner(u32),
    /// A simulated lingering, creeper or dragon area-effect cloud.
    Cloud(u32),
    /// A live lightning bolt (`minecraft:lightning_bolt`).
    Bolt(u32),
    /// A general entity row, by its entity id (#792).
    General(u32),
    /// A cast fishing hook (`minecraft:fishing_bobber`), which lives with its caster.
    Hook(u32),
    /// The fence knot a lead tie made, by entity id.
    Knot(u32),
    /// A thrown, summoned or loaded eye of ender (`minecraft:eye_of_ender`), by entity id.
    Eye(u32),
}

impl Target {
    /// A player, in place or not (`instanceof ServerPlayer`).
    pub fn is_player(self) -> bool {
        matches!(self, Target::Player | Target::Guest(_))
    }

    /// A target with a `LivingEntity` body.
    pub fn is_living(self) -> bool {
        self.is_player() || matches!(self, Self::Mob(_) | Self::Stand(_) | Self::Dragon(_))
    }
}

macro_rules! target_family {
    (
        ()
        $($field:ident: $body:ty => $family:ident, $target:ident, $name:literal, $flags:tt,)*
    ) => {
        impl Target {
            /// The target of the entity `id` held in `family`'s column.
            pub const fn from_family(family: Family, id: u32) -> Self {
                match family {
                    $(Family::$family => Self::$target(id),)*
                }
            }

            /// The family a target's body lives in; none for a player, a guest or a dragon part.
            pub const fn family(self) -> Option<Family> {
                match self {
                    $(Self::$target(_) => Some(Family::$family),)*
                    Self::Player | Self::Guest(_) | Self::DragonPart(_) => None,
                }
            }

            /// The entity id a target names; none for a player or a guest.
            pub const fn entity_id(self) -> Option<u32> {
                match self {
                    $(Self::$target(id) => Some(id),)*
                    Self::DragonPart(id) => Some(id),
                    Self::Player | Self::Guest(_) => None,
                }
            }
        }
    };
}

crate::level_family_table!({ target_family }());

impl Target {
    /// The network id of a target that is no player: its entity id, none past what the wire carries.
    pub fn non_player_entity_id(self) -> Option<i32> {
        i32::try_from(self.entity_id()?).ok()
    }
}

/// The entity id a summoned stack's root is known by.
pub fn target_id(t: Target) -> Option<u32> {
    t.entity_id()
}

/// `Entity.setXRot`: wrap before clamping the pitch.
pub fn entity_pitch(pitch: f32) -> f32 {
    (pitch % 360.0).clamp(-90.0, 90.0)
}

/// `PositionMoveRotation.calculateAbsolute` and `TeleportCommand.performTeleport`.
pub fn teleport_velocity(velocity: Vec3, relative: [bool; 3], fall_flying: bool) -> Vec3 {
    Vec3::new(
        if relative[0] { velocity.x } else { 0.0 },
        if relative[1] && fall_flying {
            velocity.y
        } else {
            0.0
        },
        if relative[2] { velocity.z } else { 0.0 },
    )
}

/// An entity of a type Sunrise does not simulate: raw compound lives in `persist.raw`.
#[derive(Clone, Debug)]
pub struct OtherEntity {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: sunrise_mod_runtime::attachments::AttachmentLifetime,
    pub id: u32,
    pub kind: String,
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    /// A `minecraft:interaction` saved settings; None for every other kind.
    pub interaction: Option<super::interactions_common::InteractionState>,
    /// Only explicitly loaded leash knots own this BlockAttachedEntity check counter.
    pub knot_check: Option<u8>,
    /// What `entity_size` answered at its last size refresh (`EntityEvent.Size`).
    pub size_answer: Option<sunrise_sim::pose::SizeAnswer>,
}

sunrise_mod_runtime::impl_attachment_lifetime!(OtherEntity);

impl OtherEntity {
    /// Physical query bounds, not display rendering/culling dimensions.
    pub fn display_marker_or_interaction_bounds(&self) -> Option<sunrise_core::geometry::Aabb> {
        let dimensions = self.vanilla_dimensions()?;
        let vanilla = if let Some(settings) = self.interaction {
            let mut interaction = crate::game::interactions_common::RemoteInteraction::new([
                self.position.x,
                self.position.y,
                self.position.z,
            ]);
            interaction.width = settings.width;
            interaction.height = settings.height;
            interaction.response = settings.response;
            interaction.bounds()
        } else {
            // Display and Marker have zero-sized physical dimensions.
            sunrise_core::geometry::Aabb::new(self.position, self.position)
        };
        Some(sunrise_sim::pose::SizeAnswer::sized_box(
            self.size_answer,
            dimensions,
            self.position,
            vanilla,
        ))
    }

    /// `Entity.getDimensions(pose)` of a display, a marker or an interaction this list holds,
    /// the kinds whose box follows their size here: an interaction's
    /// `EntityDimensions.scalable(width, height)`, none for a display or a marker. None for
    /// every other kind the list keeps without simulating it (a leash knot), which isn't asked.
    pub fn vanilla_dimensions(&self) -> Option<[f32; 3]> {
        if !matches!(
            self.kind.as_str(),
            "minecraft:block_display"
                | "minecraft:item_display"
                | "minecraft:text_display"
                | "minecraft:marker"
                | "minecraft:interaction"
        ) {
            return None;
        }
        Some(match self.interaction {
            Some(settings) => [settings.width, settings.height, settings.height * 0.85],
            None => [0.0; 3],
        })
    }
}

pub fn err(key: &str, args: &[&dyn std::fmt::Display]) -> CommandError {
    CommandError::tr(key, args)
}

/// Format and validate a command failure as the sink sees it, including any timestamp.
pub fn formatted_command_failure(message: Text, timestamp: Option<Text>) -> Text {
    use serde_json::Value;
    use sunrise_core::nbt;

    let format = |message| {
        let failure = Text::empty().append(message).with_color(text::RED);
        match &timestamp {
            Some(prefix) => prefix.clone().append(failure),
            None => failure,
        }
    };
    let output = format(message);
    let serializes = || {
        let component = output.component_view();
        let mut limits = nbt::Limits::default();
        // Check depth before recursing into the component converters.
        let mut pending = vec![(component.as_ref(), 0)];
        while let Some((node, depth)) = pending.pop() {
            match node {
                Value::Object(_) | Value::Array(_) if depth >= limits.max_depth => return false,
                Value::Object(fields) => pending.extend(fields.values().map(|v| (v, depth + 1))),
                Value::Array(values) => pending.extend(values.iter().map(|v| (v, depth + 1))),
                _ => {}
            }
        }
        let tag = if timestamp.is_some() {
            sunrise_game_data::scoreboard::component_tag(&component)
        } else {
            sunrise_sim::lan::data::component_nbt(&component)
        };
        if timestamp.is_some() {
            // The saved component sits under chunk root, block_entities/Entities, and entry.
            limits.max_depth = nbt::Limits::saved().max_depth - 3;
        }
        // Use the strict writer so overlong strings and deep wrappers are refused.
        nbt::write_network(&tag, limits).is_ok()
    };
    if serializes() {
        output
    } else {
        format(Text::tr("command.failed", &[]))
    }
}

/// Exclude natural fence knots from targets a command moves or kills (#13036).
pub fn without_knots(targets: Vec<Target>) -> R<Vec<Target>> {
    let found = !targets.is_empty();
    let kept: Vec<Target> = targets
        .into_iter()
        .filter(|t| !matches!(t, Target::Knot(_)))
        .collect();
    if found && kept.is_empty() {
        return Err(err("argument.entity.notfound.entity", &[]));
    }
    Ok(kept)
}

/// `EntityType.getDescriptionId`: `entity.<namespace>.<path>`.
pub fn entity_name_key(id: &str) -> String {
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    format!("entity.{namespace}.{}", path.replace('/', "."))
}

pub fn texts(args: &[Text]) -> Vec<Text> {
    args.to_vec()
}

/// String.format(Locale.ROOT, "%.<decimals>f"): half-up decimal rounding.
pub fn percent_f(v: f64, decimals: usize) -> String {
    sunrise_core::java_number::format_fixed(v, decimals)
}

/// String.format(Locale.ROOT, "%f").
pub fn format_double(v: f64) -> String {
    percent_f(v, 6)
}

/// `EntitySelectorParser.createRotationPredicate`: wrapped angle range check.
pub fn rotation_in((lo, hi): (Option<f64>, Option<f64>), angle: f32) -> bool {
    let min = wrap_degrees(lo.unwrap_or(0.0) as f32);
    let max = wrap_degrees(hi.unwrap_or(359.0) as f32);
    let angle = wrap_degrees(angle);
    if min > max {
        angle >= min || angle <= max
    } else {
        angle >= min && angle <= max
    }
}

/// Format the clickable context line under a syntax error, if the error has one.
pub fn format_syntax_failure_context(e: &CommandError, command: &str) -> Option<Text> {
    let window = e.context_window()?;
    let suggest = Style {
        click: Some(text::ClickEvent::SuggestCommand(format!("/{command}"))),
        ..Style::default()
    };
    let mut context = Text::empty();
    if window.ellipsis {
        context.push("...");
    }
    context.push(window.before.as_str());
    if !window.after.is_empty() {
        context.push(
            Text::literal(window.after)
                .with_color(text::RED)
                .underlined(),
        );
    }
    context.push(
        Text::translate("command.context.here", &[])
            .with_color(text::RED)
            .italic(),
    );
    Some(context.with_color(text::GRAY).with_style(&suggest))
}

pub fn num(n: impl std::fmt::Display) -> Text {
    Text::literal(n.to_string())
}

impl crate::game::CommonGame<'_> {
    /// `EntityType.getDimensions().eyeHeight()` from `entity-types.json`, cached once.
    pub fn type_eye_height(&self, ty: &str) -> f64 {
        // LOOKUP
        static EYE_HEIGHTS: std::sync::OnceLock<sunrise_core::fast_hash::FxHashMap<String, f64>> =
            std::sync::OnceLock::new();
        EYE_HEIGHTS
            .get_or_init(|| {
                std::fs::read(self.options.resources.join("entity-types.json"))
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .and_then(|v| {
                        v.as_object().map(|o| {
                            o.iter()
                                .filter_map(|(k, t)| {
                                    Some((k.clone(), f64::from(t["eye_height"].as_f64()? as f32)))
                                })
                                .collect()
                        })
                    })
                    .unwrap_or_default()
            })
            .get(ty)
            .copied()
            .unwrap_or(0.0)
    }

    /// `VersionCommand.dumpVersion`'s lines: Sunrise reports the version it implements.
    pub fn version_lines(&self) -> Vec<Text> {
        let protocol = sunrise_protocol::PROTOCOL_VERSION;
        let mut lines: Vec<Text> = [
            ("commands.version.id", vec![Text::literal(VERSION_ID)]),
            (
                "commands.version.name",
                vec![Text::literal(VANILLA_VERSION)],
            ),
            ("commands.version.data", vec![num(DATA_VERSION)]),
            ("commands.version.series", vec![Text::literal("main")]),
            (
                "commands.version.protocol",
                vec![num(protocol), Text::literal(format!("0x{protocol:x}"))],
            ),
            (
                "commands.version.build_time",
                vec![Text::literal(BUILD_TIME)],
            ),
            (
                "commands.version.pack.resource",
                vec![Text::literal("97.1")],
            ),
            ("commands.version.pack.data", vec![Text::literal("121.0")]),
        ]
        .into_iter()
        .map(|(key, args)| Text::translate(key, &args))
        .collect();
        lines.push(Text::translate(
            if STABLE {
                "commands.version.stable.yes"
            } else {
                "commands.version.stable.no"
            },
            &[],
        ));
        lines
    }

    /// `Player.getDisplayName`: formatted team name with suggest, hover, and insertion.
    pub fn player_text(&self, name: &str, uuid: u128) -> Text {
        let shown = match self.score.board.players_team(name) {
            Some(team) => team.formatted_name(Text::literal(name)),
            None => Text::literal(name),
        };
        let mut shown = shown.with_component_fields(vec![
            (
                "click_event".into(),
                serde_json::json!({"action": "suggest_command", "command": format!("/tell {name} ")}),
            ),
            (
                "hover_event".into(),
                serde_json::json!({"action": "show_entity", "id": "minecraft:player",
                    "uuid": sunrise_protocol::crypto::uuid_string(uuid), "name": name}),
            ),
            ("insertion".into(), name.into()),
        ]);
        sunrise_sim::lan::hub::native_player_name_format(
            &self.loop_context,
            &Text::literal(name),
            &mut shown,
        );
        shown
    }

    /// The player's movement collides with the border as it is now (`CollisionGetter.borderCollision`).
    pub fn player_border(&mut self, lp: &mut crate::game::CommonTurn) {
        if let Some(p) = lp.pl.player.as_mut() {
            p.border = Some(lp.lv.border.geometry().clone());
        }
    }

    pub fn data_block_name(&self, lp: &crate::game::CommonTurn, p: [i32; 3]) -> String {
        let state = lp.lv.world.block(p[0], p[1], p[2]);
        self.pack
            .assets
            .registry
            .state(state)
            .map_or_else(|| "minecraft:air".into(), |s| s.name.to_string())
    }
}

pub trait CommandsCommonGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// `ItemStack.getDisplayName`: hover name in brackets, coloured and carrying show_item hover.
    fn stack_display_name(&self, s: &ItemStack) -> Text {
        let item = &*s.item;
        let empty = item == "minecraft:air" || s.count == 0;
        let custom = s.data().and_then(|data| data.custom_name.as_ref());
        let hover = self.stack_hover_name_text(s);
        // Component.empty().append(getHoverName()), italic for a custom name.
        let mut name = Text::empty().append(hover);
        if custom.is_some() {
            name = name.italic();
        }
        let wrapped = Text::translate("chat.square_brackets", &[name]);
        if empty {
            return wrapped;
        }

        // HoverEvent.ShowItem: the count only when it is not one.
        let mut shown = serde_json::json!({"action": "show_item", "id": item});
        if s.count != 1 {
            shown["count"] = s.count.into();
        }
        // ItemStackTemplate.fromNonEmptyStack keeps the stack's component patch.
        if let Some(patch) = sunrise_items::item_data::encode_components(s, self.items())
            && let Ok(components) = sunrise_core::json_nbt::tag_to_json(&patch)
        {
            shown["components"] = components;
        }
        wrapped
            .with_color(self.stack_rarity_color(s))
            .with_component_fields(vec![("hover_event".into(), shown)])
    }

    /// `ItemStack.getMaxStackSize`: the `max_stack_size` component, else the item's.
    fn stack_max_size(&self, s: &ItemStack) -> u32 {
        if let Some(Tag::Int(n)) = s.data().and_then(|d| d.other("minecraft:max_stack_size")) {
            return (*n).clamp(1, 99) as u32;
        }
        self.items().get(&s.item).map_or(64, |i| i.max_stack)
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> CommandsCommonGameExt1<'__sg> for G {}

/// Whether `uuid` is the player in place (`Target::Player`): during a guest's turn that is the guest, not the
/// level's own player (the world owner), whom `Level.getEntity(UUID)` finds only while they are in the level.
pub fn is_player_in_place(
    uuid: [i32; 4],
    acting: Option<u128>,
    level_player: Option<[i32; 4]>,
) -> bool {
    match acting {
        Some(guest) => sunrise_sim::lan::playerdata::ints_uuid(uuid) == guest,
        None => Some(uuid) == level_player,
    }
}

/// What the model keeps outside a stored block entity's `encoded` form
/// (`BlockEntity.saveWithFullMetadata`): the lock, the hopper's
/// `TransferCooldown` (`HopperBlockEntity.saveAdditional`), the custom name
/// and the pending loot table.
pub fn stored_block_entity_data(
    world: &sunrise_level::world::World,
    key: (i32, i32, i32),
    name: &str,
    entity: &BlockEntity,
    items: &sunrise_items::items::Items,
    hopper_cooldown: impl FnOnce() -> i32,
) -> Tag {
    let pending = world
        .chunks
        .get(&(key.0 >> 4, key.2 >> 4))
        .and_then(|chunk| chunk.saved.as_ref())
        .and_then(|saved| saved.pending_loot.get(&key));
    save::block_entity_encode::data_with(
        key,
        entity,
        name,
        save::block_entity_encode::DataFields {
            lock: world.block_lock(key),
            custom_name: world.block_names.get(&key),
            pending,
            hopper_cooldown: (name == "minecraft:hopper").then(hopper_cooldown),
        },
        items,
        |_| None,
    )
}

/// One addressable slot.
#[derive(Clone, Debug, PartialEq)]
pub enum Slot {
    /// `inventory[0..36]`: hotbar then the main rows.
    Inv(usize),
    /// The selected hotbar slot as `weapon.mainhand` names it: the equipment's
    /// `setItemSlot`, where `hotbar.N` is the inventory's `setItem`.
    MainHand,
    /// `armor[0..4]` (head, chest, legs, feet).
    Armor(usize),
    Offhand,
    /// The player's body or saddle (`EquipmentSlot` ordinal, `Game::equipment`).
    Equipment(usize),
    Ender(usize),
    /// A mob's equipment by name (`mainhand`, `offhand`, `head`, ...).
    Mob(u32, &'static str),
    /// An armor stand's equipment (`EquipmentSlot` ordinal).
    Stand(u32, usize),
    /// The ender dragon's equipment (`EquipmentSlot` ordinal).
    Dragon(u32, usize),
    Frame(u32),
    /// A dropped item's stack: `ItemEntity.getSlot(0)`, the `contents` slot.
    Item(u32),
    /// A chest or hopper minecart's slot (`ContainerEntity.getChestVehicleSlot`).
    Cart(u32, usize),
    Block([i32; 3], usize),
    /// A slot of another player (`for_player`): reached with their state in place.
    Guest(u32, Box<Slot>),
    /// A component collection for writes, or an indexed component item for reads.
    Contents(Box<Slot>, Component),
    ContentItem(Box<Slot>, Component, usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Component {
    Container,
    Bundle,
    Charged,
}

impl Component {
    pub fn named(name: &str) -> Option<Self> {
        match name.strip_prefix("minecraft:").unwrap_or(name) {
            "container" => Some(Self::Container),
            "bundle_contents" => Some(Self::Bundle),
            "charged_projectiles" => Some(Self::Charged),
            _ => None,
        }
    }
    /// The component's slots as a command sees them: a bundle's are its effective contents
    /// (its own list, or its item's default), the same list the menus and the tooltip read.
    pub fn items(
        self,
        catalog: &sunrise_items::items::Items,
        stack: &ItemStack,
    ) -> Vec<Option<ItemStack>> {
        if self == Self::Bundle {
            return sunrise_items::bundle::contents_of(catalog, stack)
                .map_or_else(Vec::new, |inside| {
                    inside.iter().cloned().map(Some).collect()
                });
        }
        let Some(data) = stack.data() else {
            return Vec::new();
        };
        match self {
            Self::Container => {
                let size = data
                    .container
                    .iter()
                    .map(|(i, _)| usize::from(*i) + 1)
                    .max()
                    .unwrap_or(0);
                let mut out = vec![None; size];
                for (i, item) in &data.container {
                    out[usize::from(*i)] = Some(item.clone());
                }
                out
            }
            Self::Bundle => unreachable!("a bundle's slots are read above"),
            Self::Charged => data.charged.iter().cloned().map(Some).collect(),
        }
    }
    /// ComponentSlotCollection writes a single normalized component back to
    /// its live parent; all unrelated parent components remain modeled.
    pub fn store(
        self,
        catalog: &sunrise_items::items::Items,
        stack: &mut ItemStack,
        mut slots: Vec<Option<ItemStack>>,
    ) {
        for slot in &mut slots {
            if slot
                .as_ref()
                .is_some_and(|s| s.count == 0 || &*s.item == "minecraft:air")
            {
                *slot = None;
            }
        }
        if self == Self::Bundle {
            // BundleContents.Mutable.mergeIdenticalStacks: merge into a later
            // matching entry, preserving the order of the surviving entries.
            let mut i = 0;
            while i < slots.len() {
                let Some(item) = slots[i].as_ref() else {
                    slots.remove(i);
                    continue;
                };
                if let Some(j) = (i + 1..slots.len()).find(|&j| {
                    slots[j]
                        .as_ref()
                        .is_some_and(|s| s.same_item_same_components(item))
                }) {
                    let count = item.count;
                    slots[j].as_mut().unwrap().count += count;
                    slots.remove(i);
                } else {
                    i += 1;
                }
            }
        }
        if self == Self::Bundle {
            // The same prototype-aware write as the menus: clearing the last slot leaves an
            // effective empty component.
            sunrise_items::bundle::set_contents(
                catalog,
                stack,
                slots.into_iter().flatten().collect(),
            );
            return;
        }
        let data = stack.data_mut();
        match self {
            Self::Container => {
                data.container = slots
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, s)| s.map(|s| (i as u8, s)))
                    .collect()
            }
            Self::Bundle => unreachable!("a bundle is written above"),
            Self::Charged => data.charged = slots.into_iter().flatten().collect(),
        }
        stack.tidy();
    }
}

impl crate::game::CommonGame<'_> {
    pub fn decorate_entity_display_name_with_uuid(
        kind: &str,
        uuid: Option<[i32; 4]>,
        team: Option<&sunrise_game_data::scoreboard::Team>,
        name: Text,
    ) -> Text {
        let shown = match team {
            Some(team) => team.formatted_name(name.clone()),
            None => name.clone(),
        };
        let Some(uuid) = uuid else {
            return shown;
        };
        let uuid = sunrise_sim::save::uuid_text(uuid);
        let kind = sunrise_command::args::normalize(kind);
        shown.set_component_fields(vec![
            (
                "hover_event".into(),
                serde_json::json!({
                    "action": "show_entity",
                    "id": kind,
                    "uuid": uuid,
                    "name": name.component(),
                }),
            ),
            ("insertion".into(), uuid.into()),
        ])
    }

    /// Decoded `CustomName` with `Entity.removeAction` applied, or `None` when
    /// absent or invalid under vanilla's `ComponentSerialization.CODEC`.
    fn custom_name_of(&self, lp: &crate::game::CommonTurn, id: u32) -> Option<Text> {
        let raw = self.persist_raw(lp, id)?.get("CustomName")?;
        let decoded = sunrise_sim::entity_nbt::decode_custom_name_text(raw)?;
        Some(sunrise_game_data::scoreboard::remove_click_events(&decoded))
    }

    /// Shared `Entity.getDisplayName` decoration: `PlayerTeam.formatNameForTeam`
    /// of `getName()`, then `withHoverEvent(createHoverEvent())` (a `ShowEntity`
    /// of the type, UUID and name) and `withInsertion(getStringUUID())`.
    fn decorate_entity_display_name(
        &self,
        lp: &crate::game::CommonTurn,
        id: u32,
        kind: &str,
        team: Option<&sunrise_game_data::scoreboard::Team>,
        name: Text,
    ) -> Text {
        Self::decorate_entity_display_name_with_uuid(
            kind,
            entity_uuid_of(&lp.lv.store, id),
            team,
            name,
        )
    }
}

pub trait CommandsCommonGameExt2<'__sg>: crate::game::SideGame<'__sg> {
    /// The guest `conn` of the server’s LAN hub.
    fn command_guest<'__loan>(&'__loan self, conn: u32) -> Option<&'__loan Guest>
    where
        '__sg: '__loan,
    {
        crate::game::side_ops::player::SideOps::side_command_guest(self.side_state(), conn)
    }

    /// The guest `conn`'s row with its record's items and body.
    fn command_guest_read<'l>(
        &'l self,
        lp: &'l crate::game::Turn<Self::TurnSide>,
        conn: u32,
    ) -> Option<sunrise_sim::lan::GuestRead<'l>>
    where
        '__sg: 'l,
    {
        crate::game::side_ops::player::SideOps::side_command_guest_view(self.side_state(), lp, conn)
    }

    /// `LightningBolt.getName`: its decoded `CustomName` without click actions, else the type name.
    fn bolt_plain_name(&self, lp: &crate::game::Turn<Self::TurnSide>, id: u32) -> Text {
        if let Some(name) = self
            .side_entity_key_of_wire(lp, id)
            .filter(|&key| lp.common.lv.bodies.bolts.contains(key))
            .and_then(|key| self.side_entity_cold(lp, key))
            .and_then(|cold| cold.custom_name())
            .and_then(sunrise_sim::entity_nbt::decode_custom_name_text)
        {
            return sunrise_game_data::scoreboard::remove_click_events(&name);
        }
        Text::translate("entity.minecraft.lightning_bolt", &[])
    }

    /// `Entity.getYRot` and `getXRot`: the entity's angles, not the direction its model faces.
    fn target_rotation(&self, lp: &crate::game::Turn<Self::TurnSide>, t: Target) -> [f32; 2] {
        use crate::game::entity::{EntityProjection, ProjectedBody};
        use sunrise_sim::entity_nbt::loaded_rotation;
        let bodies = &lp.common.lv.bodies;
        let key = |id| self.side_entity_key_of_wire(lp, id);
        let saved_rotation = |id| {
            entity_key_of(&lp.common.lv.store, id)
                .and_then(|key| lp.common.lv.store.raw(key))
                .map_or([0.0; 2], loaded_rotation)
        };
        match t {
            Target::Player => [lp.common.pl.yaw, lp.common.pl.pitch],
            Target::Guest(conn) => self
                .command_guest_read(lp, conn)
                .and_then(|guest| guest.projected_rotation())
                .unwrap_or([0.0; 2]),
            Target::Painting(id) => key(id)
                .and_then(|key| bodies.paintings.get(key))
                .map_or([0.0; 2], |a| {
                    [f32::from(a.facing) * 90.0, saved_rotation(id)[1]]
                }),
            Target::Fangs(id) => key(id)
                .filter(|&key| bodies.fangs.contains(key))
                .and_then(|key| self.side_entity_base(lp, key))
                .map_or([0.0; 2], |base| [base.yaw, saved_rotation(id)[1]]),
            Target::Cloud(id) => saved_rotation(id),
            Target::Cushion(id) => key(id)
                .and_then(|key| bodies.cushions.get(key))
                .map_or([0.0; 2], |a| [a.yaw, saved_rotation(id)[1]]),
            Target::Hook(id) => {
                <Self::State as crate::game::side_ops::items::SideOps>::side_command_hook_rotation(
                    lp, self, id,
                )
                .unwrap_or([0.0; 2])
            }
            Target::Other(id) => {
                crate::game::side_ops::player::SideOps::side_other_entity_rotation(
                    self.side_state(),
                    lp,
                    id,
                )
                .unwrap_or([0.0; 2])
            }
            Target::General(id) => key(id)
                .and_then(|key| {
                    let body = bodies.general.get(key)?;
                    ProjectedBody::new(body, self.side_entity_base(lp, key)?).projected_rotation()
                })
                .or_else(|| {
                    crate::game::side_ops::mobs_rest::SideOps::side_remote_general_rotation(
                        self.side_state(),
                        id,
                    )
                })
                .unwrap_or([0.0; 2]),
            // Dragon parts aren't admitted by UUID. Natural fence knots never turn.
            Target::DragonPart(_) | Target::Knot(_) => [0.0; 2],
            other => self
                .side_entity_projection(lp, other, |entity| entity.projected_rotation())
                .flatten()
                .unwrap_or([0.0; 2]),
        }
    }

    /// `ServerLevel.getEntity(UUID)`: any entity the level in place holds, not
    /// only mobs (displays, armor stands, items...).
    fn target_with_uuid(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        uuid: [i32; 4],
    ) -> Option<Target> {
        if is_player_in_place(
            uuid,
            crate::game::Side::actor_uuid(self.side_state()),
            self.level.player_uuid,
        ) {
            if crate::game::Side::native_command_filter(self.side_state()) {
                return <Self::State as crate::game::side_ops::player::SideOps>::side_filtered_command_player_target(lp, self, uuid);
            }
            return Some(Target::Player);
        }
        let key = self.side_entity_key_by_uuid(lp, sunrise_sim::store::base::uuid_to_u128(uuid))?;
        let id = self.side_entity_base(lp, key)?.id.get();
        self.level_entity(lp, i32::try_from(id).ok()?)
    }

    /// `Level.getEntity`: the entity of the level in place with a network
    /// id, players aside.
    fn level_entity(&self, lp: &crate::game::Turn<Self::TurnSide>, id: i32) -> Option<Target> {
        let id = id as u32;
        match <Self::State as crate::game::side_ops::world::SideOps>::side_server_resident_entity(
            lp, self, id,
        ) {
            Some(resident)
                if resident.dim == lp.common.lv.dim()
                    && !matches!(
                        resident.target,
                        Target::Player | Target::Guest(_) | Target::Hook(_) | Target::DragonPart(_)
                    ) =>
            {
                Some(resident.target)
            }
            // A client's own copy of a row its server shows it.
            _ => crate::game::side_ops::mobs_rest::SideOps::side_remote_general_type_slot(
                self.side_state(),
                id,
            )
            .map(|_| Target::General(id)),
        }
    }

    fn entity_tag_matches(&self, tag: &str, ty: &str) -> bool {
        let tag = sunrise_command::args::normalized(tag);
        self.items().entity_type_tags.contains(&tag, ty)
    }

    /// The name of the player the game acts for: a guest's own while their
    /// command or action runs (`Player.getName`).
    fn acting_player_name<'__loan>(
        &'__loan self,
        _lp: &'__loan crate::game::Turn<Self::TurnSide>,
    ) -> &'__loan str
    where
        '__sg: '__loan,
    {
        crate::game::Side::actor_name(self.side_state()).unwrap_or(PLAYER_NAME)
    }

    /// Entity.getDisplayName.
    fn target_name(&self, lp: &crate::game::Turn<Self::TurnSide>, t: Target) -> Text {
        match t {
            Target::Player => {
                let name = self.acting_player_name(lp);
                if let Some(uuid) = crate::game::Side::actor_uuid(self.side_state()) {
                    return self.player_text(name, uuid);
                }
                match self.score.board.players_team(name) {
                    // PlayerTeam.formatNameForTeam.
                    Some(team) => team.formatted_name(Text::literal(name)),
                    None => Text::literal(name),
                }
            }
            Target::Guest(conn) => match self.command_guest(conn) {
                Some(g) => self.player_text(&g.name, g.uuid),
                None => Text::empty(),
            },
            Target::Mob(id) => self.mob_command_name(lp, id),
            other => self.entity_display_name(lp, other),
        }
    }

    /// `PlayerList.getPlayers` but the player in place: the guests who
    /// joined the world.
    fn command_players<'__loan>(
        &'__loan self,
        lp: &crate::game::Turn<Self::TurnSide>,
    ) -> impl Iterator<Item = &'__loan Guest>
    where
        '__sg: '__loan,
    {
        let acting = crate::game::Side::actor_conn(self.side_state());
        crate::game::side_ops::lan::SideOps::side_command_players(self.side_state())
            .filter(move |g| Some(g.conn) != acting && self.native_command_player_available(lp, g))
    }

    /// Native console calls cannot reach an outer turn's displaced player.
    /// Ordinary command resolution is unchanged, including nested turns.
    fn native_command_player_available(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        guest: &Guest,
    ) -> bool {
        !crate::game::Side::native_command_filter(self.side_state())
            || self.entity(lp, guest.entity_id as u32).is_some()
    }

    /// `EntitySelector.findEntities` with a UUID: the player with it, else
    /// the entity.
    fn target_by_uuid(&self, lp: &crate::game::Turn<Self::TurnSide>, uuid: u128) -> Option<Target> {
        let own = crate::game::Side::actor_uuid(self.side_state()).or_else(|| {
            self.level.player_uuid.map(|[a, b, c, d]| {
                (u128::from(a as u32) << 96)
                    | (u128::from(b as u32) << 64)
                    | (u128::from(c as u32) << 32)
                    | u128::from(d as u32)
            })
        });
        if lp.common.pl.player.is_some() && own == Some(uuid) {
            return (!crate::game::Side::actor_fake(self.side_state())).then_some(Target::Player);
        }
        if let Some(g) = self.command_players(lp).find(|g| g.uuid == uuid) {
            return Some(Target::Guest(g.conn));
        }
        let words = [96, 64, 32, 0].map(|shift| (uuid >> shift) as u32 as i32);
        self.target_with_uuid(lp, words)
    }

    fn target_type(&self, lp: &crate::game::Turn<Self::TurnSide>, t: Target) -> String {
        let bodies = &lp.common.lv.bodies;
        let key = |id| self.side_entity_key_of_wire(lp, id);
        match t {
            Target::Player | Target::Guest(_) => "minecraft:player".into(),
            Target::Mob(id) => key(id)
                .and_then(|key| bodies.mobs.get(key))
                .map_or_else(String::new, |m| {
                    sunrise_command::args::normalize(&m.kind.id)
                }),
            Target::Item(_) => "minecraft:item".into(),
            Target::Orb(_) => "minecraft:experience_orb".into(),
            Target::Projectile(id) => key(id)
                .and_then(|key| bodies.projectiles.get(key))
                .map_or_else(String::new, |p| p.entity_type().into()),
            Target::Stand(_) => "minecraft:armor_stand".into(),
            Target::General(id) => self
                .general_kind(lp, id)
                .map_or_else(String::new, str::to_owned),
            Target::Frame(id) => {
                if key(id)
                    .and_then(|key| bodies.item_frames.get(key))
                    .is_some_and(|f| f.glow)
                {
                    "minecraft:glow_item_frame".into()
                } else {
                    "minecraft:item_frame".into()
                }
            }
            Target::Painting(_) => "minecraft:painting".into(),
            Target::Boat(id) => key(id)
                .and_then(|key| bodies.boats.get(key))
                .map_or_else(|| "minecraft:oak_boat".into(), |b| b.entity_type()),
            Target::Cart(id) => key(id)
                .and_then(|key| bodies.carts.get(key))
                .map_or_else(|| "minecraft:minecart".into(), |c| c.kind.id().into()),
            Target::Other(id) => crate::game::side_ops::player::SideOps::side_other_entity_kind(
                self.side_state(),
                lp,
                id,
            )
            .map_or_else(String::new, str::to_owned),
            Target::Crystal(_) => "minecraft:end_crystal".into(),
            // `EnderDragonPart` takes its parent's type.
            Target::Dragon(_) | Target::DragonPart(_) => "minecraft:ender_dragon".into(),
            Target::Tnt(_) => "minecraft:tnt".into(),
            Target::Cushion(_) => "minecraft:cushion".into(),
            Target::Falling(_) => "minecraft:falling_block".into(),
            Target::Rocket(_) => "minecraft:firework_rocket".into(),
            Target::Trident(_) => "minecraft:trident".into(),
            Target::Fangs(_) => "minecraft:evoker_fangs".into(),
            Target::Spawner(_) => "minecraft:ominous_item_spawner".into(),
            Target::Cloud(_) => "minecraft:area_effect_cloud".into(),
            Target::Bolt(_) => "minecraft:lightning_bolt".into(),
            Target::Hook(_) => "minecraft:fishing_bobber".into(),
            Target::Knot(_) => "minecraft:leash_knot".into(),
            Target::Eye(_) => "minecraft:eye_of_ender".into(),
        }
    }

    /// `Entity.getName`: the decoded `CustomName` with click actions removed,
    /// else the entity's type name, free of team formatting, hover or insertion.
    fn target_base_name(&self, lp: &crate::game::Turn<Self::TurnSide>, t: Target) -> Text {
        let bodies = &lp.common.lv.bodies;
        let key = |id| self.side_entity_key_of_wire(lp, id);
        match t {
            Target::Player => Text::literal(self.acting_player_name(lp)),
            Target::Guest(conn) => self
                .command_guest(conn)
                .map_or_else(Text::empty, |g| Text::literal(&g.name)),
            Target::Mob(id) => key(id)
                .and_then(|key| Some((bodies.mobs.get(key)?, self.side_mob_synced(lp, key)?)))
                .map_or_else(
                    || Text::translate("entity.", &[]),
                    |(m, synced)| m.command_name(synced),
                ),
            // ItemEntity.getName: its CustomName, else the stack's item name
            // (`getItemName`: a mod item's Part, else the item's own `getName`).
            Target::Item(id) => {
                if let Some(name) = self.custom_name_of(&lp.common, id) {
                    return name;
                }
                match key(id).and_then(|key| bodies.items.get(key)) {
                    Some(item) => self.stack_item_name_text(&item.stack),
                    None => Text::literal(self.pack.names.display_item("")),
                }
            }
            // FallingBlockEntity.getTypeName: `entity.minecraft.falling_block_type`
            // with the block's name.
            Target::Falling(id) => {
                let falling = key(id).and_then(|key| bodies.falling.get(key));
                let custom = falling
                    .and_then(|f| f.saved.as_ref())
                    .and_then(|saved| saved.1.get("CustomName"))
                    .or_else(|| {
                        self.persist_raw(&lp.common, id)
                            .and_then(|r| r.get("CustomName"))
                    })
                    .and_then(sunrise_sim::entity_nbt::decode_custom_name_text)
                    .map(|text| sunrise_game_data::scoreboard::remove_click_events(&text));
                if let Some(name) = custom {
                    return name;
                }
                let block = falling
                    .map(|f| self.res.facts().get(f.state).name.replace(':', "."))
                    .unwrap_or_default();
                let block = Text::translate(&format!("block.{block}"), &[]);
                Text::translate("entity.minecraft.falling_block_type", &[block])
            }
            Target::Bolt(id) => self.bolt_plain_name(lp, id),
            // A general row keeps its name on the row, not in a saved compound.
            Target::General(id) => {
                match key(id)
                    .and_then(|key| bodies.general.get(key))
                    .and_then(|row| row.custom_name.as_ref())
                {
                    Some(name) => sunrise_game_data::scoreboard::remove_click_events(name),
                    None => Text::translate(
                        &format!("entity.{}", self.target_type(lp, t).replace(':', ".")),
                        &[],
                    ),
                }
            }
            other => {
                if let Some(name) = crate::game::commands_common::target_id(other)
                    .and_then(|id| self.custom_name_of(&lp.common, id))
                {
                    return name;
                }
                let ty = self.target_type(lp, other);
                Text::translate(&format!("entity.{}", ty.replace(':', ".")), &[])
            }
        }
    }

    /// `Entity.getDisplayName` for the mob `id`.
    fn mob_command_name(&self, lp: &crate::game::Turn<Self::TurnSide>, id: u32) -> Text {
        let Some((m, base, synced)) = self.side_entity_key_of_wire(lp, id).and_then(|key| {
            Some((
                lp.common.lv.bodies.mobs.get(key)?,
                self.side_entity_base(lp, key)?,
                self.side_mob_synced(lp, key)?,
            ))
        }) else {
            return Text::translate("entity.", &[]);
        };
        self.decorate_entity_display_name(
            &lp.common,
            id,
            &m.kind.id,
            self.mob_team_of(lp, m, base),
            m.command_name(synced),
        )
    }

    /// `Entity.getDisplayName` for any non-player, non-mob target.
    fn entity_display_name(&self, lp: &crate::game::Turn<Self::TurnSide>, t: Target) -> Text {
        let name = self.target_base_name(lp, t);
        let Some(id) = crate::game::commands_common::target_id(t) else {
            return name;
        };
        let kind = self.target_type(lp, t);
        self.decorate_entity_display_name(&lp.common, id, &kind, self.entity_team(lp, id), name)
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> CommandsCommonGameExt2<'__sg> for G {}

use crate::game::tables::GameItems as _;

use crate::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use crate::game::remote::general::GeneralGameExt1 as _;

use crate::game::scoreboard_common::CommonGameExt1 as _;

use crate::game::stack_names::StackNamesGameExt1 as _;

use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;

#[cfg(test)]
mod target_family_tests {
    use super::*;

    const PAIRS: [(Family, Target); 25] = [
        (Family::Mob, Target::Mob(7)),
        (Family::Item, Target::Item(7)),
        (Family::Orb, Target::Orb(7)),
        (Family::Projectile, Target::Projectile(7)),
        (Family::Trident, Target::Trident(7)),
        (Family::Rocket, Target::Rocket(7)),
        (Family::Tnt, Target::Tnt(7)),
        (Family::Falling, Target::Falling(7)),
        (Family::Boat, Target::Boat(7)),
        (Family::Cart, Target::Cart(7)),
        (Family::ArmorStand, Target::Stand(7)),
        (Family::ItemFrame, Target::Frame(7)),
        (Family::Painting, Target::Painting(7)),
        (Family::Cushion, Target::Cushion(7)),
        (Family::Knot, Target::Knot(7)),
        (Family::EyeOfEnder, Target::Eye(7)),
        (Family::Hook, Target::Hook(7)),
        (Family::Bolt, Target::Bolt(7)),
        (Family::Crystal, Target::Crystal(7)),
        (Family::Fangs, Target::Fangs(7)),
        (Family::OminousSpawner, Target::Spawner(7)),
        (Family::Cloud, Target::Cloud(7)),
        (Family::Dragon, Target::Dragon(7)),
        (Family::Other, Target::Other(7)),
        (Family::General, Target::General(7)),
    ];

    #[test]
    fn every_family_maps_to_its_target_and_back() {
        for (family, target) in PAIRS {
            assert_eq!(Target::from_family(family, 7), target, "{family:?}");
            assert_eq!(target.family(), Some(family), "{target:?}");
            assert_eq!(target.entity_id(), Some(7), "{target:?}");
            assert_eq!(target_id(target), Some(7), "{target:?}");
        }
    }

    #[test]
    fn players_and_dragon_parts_have_no_family() {
        assert_eq!(Target::Player.family(), None);
        assert_eq!(Target::Guest(3).family(), None);
        assert_eq!(Target::DragonPart(7).family(), None);
    }

    #[test]
    fn non_player_entity_id_names_entities_the_wire_can_carry() {
        for (_, target) in PAIRS {
            assert_eq!(target.non_player_entity_id(), Some(7), "{target:?}");
        }
        assert_eq!(Target::DragonPart(7).non_player_entity_id(), Some(7));
        assert_eq!(Target::Player.non_player_entity_id(), None);
        assert_eq!(Target::Guest(3).non_player_entity_id(), None);
        assert_eq!(Target::Mob(u32::MAX - 4096).non_player_entity_id(), None);
        assert_eq!(
            Target::Mob(i32::MAX as u32).non_player_entity_id(),
            Some(i32::MAX)
        );
        assert_eq!(
            Target::Mob(i32::MAX as u32 + 1).non_player_entity_id(),
            None
        );
    }
}
