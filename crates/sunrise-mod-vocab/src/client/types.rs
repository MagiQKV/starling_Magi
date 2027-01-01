// Types that lived in the API root before the domain split.
use crate::*;

/// The family of a client notification entering the toast queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
// no wire: local client toast classification.
pub enum ToastKind {
    /// An advancement completed by the local player.
    Advancement,
    /// Newly unlocked recipe displays.
    Recipe,
    /// A tutorial hint, including its progress indicator.
    Tutorial,
    /// A system notice, such as narrator status, backups or pack downloads.
    System,
    /// A toast without one of the above families, including now-playing music.
    Other,
    /// A notification submitted through `ClientHost::add_toast`.
    Mod,
}

/// The optional 16×16 GUI icon of a [`ModToast`].
// no wire: part of a local ClientHost::add_toast argument, not a wire field.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum ToastIcon {
    /// Draw this stack's item model, without a count or durability overlay.
    Item(ItemStack),
    /// Draw a sprite from the GUI atlas, identified by its resource name.
    Sprite(Identifier),
}

/// A client mod notification submitted through `ClientHost::add_toast`.
// no wire: local ClientHost::add_toast argument, not a wire field.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ModToast {
    /// Title, drawn in yellow unless styled otherwise.
    pub title: Text,
    /// Optional text under the title.
    pub description: Option<Text>,
    /// Optional icon to the left of the text.
    pub icon: Option<ToastIcon>,
    /// An optional token for replacing a visible or queued mod toast. Use your mod's namespace.
    /// Without a token, each accepted request is a separate toast.
    pub kind: Option<Identifier>,
    /// Milliseconds fully visible, before applying the user's Notification Time multiplier.
    /// `None` uses vanilla `SystemToastId`'s default of 5000 ms.
    pub display_ms: Option<u64>,
}

impl ModToast {
    /// Create a notification with just a title and vanilla's default display time.
    pub fn new(title: Text) -> Self {
        Self {
            title,
            description: None,
            icon: None,
            kind: None,
            display_ms: None,
        }
    }
}

/// Why a requested toast was not queued.
// no wire: local refusal returned by ClientHost::add_toast.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AddToastError {
    /// The host cannot submit notifications to a client window.
    Unavailable,
    /// The title or description could not be represented as game text.
    Text(TextFormError),
    /// The item stack could not be represented as an icon.
    Icon(StackWriteError),
}

impl NoBackend for AddToastError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

/// How clouds are drawn (vanilla's `CloudStatus`, the Clouds option).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: vanilla's three values, which the game matches without a wildcard
// no wire: a local client option for this session.
pub enum CloudStatus {
    /// No clouds (`OFF`, `renderClouds:false`).
    Off,
    /// Flat clouds (`FAST`, `renderClouds:fast`).
    Fast,
    /// Volumetric clouds (`FANCY`, `renderClouds:true`).
    Fancy,
}

/// What a key did in an `input_key` event (GLFW's `action`: release 0, press 1, repeat 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// exhaustive: a closed set the game matches without a wildcard
// no wire: local client keyboard event action.
pub enum KeyAction {
    /// The key was let go.
    Release,
    /// The key went down.
    Press,
    /// The key is held and the operating system repeats it.
    Repeat,
}

/// A snapshot of the client window's modifier keys.
///
/// The bits use GLFW's input-event encoding: shift 1, control 2, alt 4 and super 8.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
// no wire: local client keyboard modifier snapshot.
pub struct ClientModifiers {
    /// Modifier bits in GLFW's input-event encoding.
    pub bits: u32,
}

impl ClientModifiers {
    /// Construct a snapshot from GLFW modifier bits.
    pub fn new(bits: u32) -> Self {
        Self { bits }
    }
    /// Whether shift is held.
    pub fn shift(self) -> bool {
        self.bits & 1 != 0
    }
    /// Whether control is held.
    pub fn control(self) -> bool {
        self.bits & 2 != 0
    }
    /// Whether alt is held.
    pub fn alt(self) -> bool {
        self.bits & 4 != 0
    }
    /// Whether super is held.
    pub fn super_key(self) -> bool {
        self.bits & 8 != 0
    }
}

/// A resolved vanilla key mapping for one running client.
///
/// Resolve it with [`vanilla_key_mapping`](crate::prelude::ClientInputClientHost::vanilla_key_mapping)
/// in `client_setup`. Keep it across rebinding, options replacement, and screen or world changes.
/// A different client refuses it with [`MappingError::Stale`]; resolve the saved mapping name
/// against that client. Persist the name, not this handle.
// no wire: process-local client mapping handle
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct VanillaKeyMappingRef {
    pub(super) client_generation: std::num::NonZeroU64,
    pub(super) slot: usize,
}

/// A resolved mod key mapping in the current client's registration roster.
///
/// Resolve it with [`mod_key_mapping`](crate::prelude::ClientInputClientHost::mod_key_mapping)
/// after registration, usually in `client_setup`. Rebinding, resetting and changing screens do not
/// invalidate it. If the client or its ordered registration roster is replaced, discard the stale
/// handle and resolve again. Persist the owner and id, not this handle.
// no wire: process-local registered key mapping handle
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModKeyMappingRef {
    pub(super) registry_generation: std::num::NonZeroU64,
    pub(super) slot: usize,
}

/// Why resolving or using a vanilla key mapping, or reading a translated mod key label, was refused.
// no wire: refusal of a process-local client mapping operation
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MappingError {
    /// Resolution found no vanilla mapping with the given name.
    Unknown {
        /// The name asked for.
        key: String,
    },
    /// The handle does not belong to the current client or no longer identifies a mapping.
    Stale,
    /// No client mapping backend is available in this host or phase.
    Unavailable,
    /// The translated binding label could not be represented as API text.
    Label(TextFormError),
}

impl NoBackend for MappingError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

impl From<TextFormError> for MappingError {
    fn from(error: TextFormError) -> Self {
        Self::Label(error)
    }
}

impl std::fmt::Display for MappingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown { key } => write!(f, "unknown vanilla mapping {key:?}"),
            Self::Stale => f.write_str("stale vanilla mapping handle"),
            Self::Unavailable => f.write_str("client mappings are unavailable"),
            Self::Label(error) => write!(f, "invalid mapping label: {error}"),
        }
    }
}

impl std::error::Error for MappingError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Label(error) => Some(error),
            _ => None,
        }
    }
}

/// Why [`confirm_link`](crate::prelude::ClientInputClientHost::confirm_link) opened no prompt.
/// Nothing is opened or changed when it is returned.
// no wire: refusal of a process-local client operation
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OpenLinkError {
    /// The text is not an http or https URI (`Util.parseAndValidateUntrustedUri`): another
    /// scheme (`file:`, `javascript:`, `ftp:`), no scheme, or a malformed URI such as one with
    /// a space. The scheme is matched without regard to case.
    Invalid,
    /// This host has no native window (a server or a headless host).
    Unavailable,
}

impl std::fmt::Display for OpenLinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Invalid => "the link is not a valid http or https URI",
            Self::Unavailable => "there is no window to show the link in",
        })
    }
}

impl std::error::Error for OpenLinkError {}

/// Why [`open_path`](crate::prelude::ClientInputClientHost::open_path) opened nothing.
// no wire: refusal of a process-local client operation
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OpenPathError {
    /// The path does not exist. No process was started.
    NotFound,
    /// The operating system could not hand the path to the desktop's handler; the text is the
    /// system's own error.
    Failed(String),
    /// This host has no native window (a server or a headless host).
    Unavailable,
}

impl std::fmt::Display for OpenPathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("the path does not exist"),
            Self::Failed(error) => write!(f, "the desktop could not open the path: {error}"),
            Self::Unavailable => f.write_str("there is no desktop to open the path in"),
        }
    }
}

impl std::error::Error for OpenPathError {}

/// A read-only view of a play packet in `Hooks::client_packet` or `Hooks::client_packet_send`.
///
/// The view is valid only during the hook. Only custom payloads expose more
/// than the packet type. Copy any data you need to keep after the hook returns.
// no wire: borrows the decoded packet for synchronous observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClientPacket<'a> {
    /// The protocol type, such as `minecraft:ping` or `minecraft:custom_payload`.
    /// An id outside the protocol's packet table is reported as `sunrise:unknown`.
    pub id: &'a Identifier,
    /// The channel and bytes of a custom payload; `None` for other packet types.
    pub custom_payload: Option<ClientPayload<'a>>,
}

impl<'a> ClientPacket<'a> {
    /// Construct a view from a borrowed type identifier and an optional payload view.
    pub fn new(id: &'a Identifier, custom_payload: Option<ClientPayload<'a>>) -> Self {
        Self { id, custom_payload }
    }
}

/// A borrowed channel and uninterpreted byte slice from a play custom payload.
// no wire: borrows the decoded packet for synchronous observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
// no wire: local envelope for already-encoded server custom payload bytes.
pub struct ClientPayload<'a> {
    /// The namespaced plugin channel, exactly as carried by the packet.
    pub channel: &'a str,
    /// The payload bytes, without the packet id or channel prefix.
    pub data: &'a [u8],
}

impl<'a> ClientPayload<'a> {
    /// Borrow a custom payload's channel and bytes without interpreting them.
    pub fn new(channel: &'a str, data: &'a [u8]) -> Self {
        Self { channel, data }
    }
}

/// Camera values from the most recently extracted world frame.
#[derive(Clone, Debug)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: local client frame camera snapshot.
pub struct Camera {
    /// The camera position in blocks (x, y, z).
    pub position: [f64; 3],
    /// The eye height above the position, in blocks.
    pub eye_height: f32,
    /// The fraction of the current tick elapsed, 0 to 1.
    pub partial_tick: f32,
    /// The horizontal rotation in degrees.
    pub yaw: f32,
    /// The vertical rotation in degrees; negative looks up.
    pub pitch: f32,
    /// The roll rotation around the view axis in degrees (`ViewportEvent.ComputeCameraAngles`).
    pub roll: f32,
    /// The vertical field of view in degrees.
    pub fov_degrees: f32,
    /// The near clip distance in blocks.
    pub near: f32,
    /// The far clip distance in blocks.
    pub far: f32,
    /// Camera-relative view matrix in column-major order.
    pub view: [f32; 16],
    /// Reversed-Z projection matrix in column-major order.
    pub projection: [f32; 16],
    /// The id of the dimension drawn, such as `minecraft:overworld`.
    pub dimension: String,
}

/// A snapshot of the client's input preferences.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: local client input options snapshot.
pub struct ClientInputOptions {
    /// Mouse sensitivity, normally between 0 and 1.
    pub sensitivity: f32,
    /// Whether horizontal mouse movement is inverted.
    pub invert_x: bool,
    /// Whether vertical mouse movement is inverted.
    pub invert_y: bool,
    /// Multiplier applied to mouse wheel movement.
    pub mouse_wheel_sensitivity: f32,
    /// Whether scroll input is reduced to discrete steps.
    pub discrete_scroll: bool,
    /// Whether crouching toggles instead of requiring a held key.
    pub toggle_crouch: bool,
    /// Whether sprinting toggles instead of requiring a held key.
    pub toggle_sprint: bool,
    /// Whether automatic jumping is enabled.
    pub auto_jump: bool,
    /// Whether cinematic smooth camera is active (`Options.smoothCamera`).
    pub smooth_camera: bool,
}

/// Snapshot of the open screen's vanilla recipe book (`RecipeBookComponent.isVisible`,
/// `RecipeBookPage.hoveredButton`). Returned by `ClientHost::recipe_book`; `None` when the
/// open screen has no recipe book.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: local client recipe-book snapshot.
pub struct RecipeBookView {
    /// Whether the recipe book panel is open (`RecipeBookComponent.isVisible`).
    pub visible: bool,
    /// The recipe button currently under the pointer (`RecipeBookPage.hoveredButton`),
    /// or `None` when the book is hidden or no recipe button is hovered.
    pub hovered: Option<RecipeEntry>,
}

impl RecipeBookView {
    /// Construct a recipe-book view snapshot.
    pub fn new(visible: bool, hovered: Option<RecipeEntry>) -> Self {
        Self { visible, hovered }
    }
}

/// The hovered recipe button's active entry (`RecipeButton.getCollection` / `getCurrentRecipe`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: local client recipe-book entry snapshot.
pub struct RecipeEntry {
    /// The recipe identifier (`minecraft:oak_planks`), or empty if the server sent a display
    /// with no matching local recipe id.
    pub id: String,
    /// The book's display id (`RecipeButton.getCurrentRecipe`, `RecipeDisplayId`), accepted by
    /// `ClientHost::place_recipe`.
    pub book_id: i32,
    /// Whether this entry can be crafted from the open menu's items (`RecipeCollection.isCraftable`).
    pub craftable: bool,
    /// How many recipes share this button (`RecipeButton.isOnlyOption` is `alternatives <= 1`;
    /// 1 for an individual entry in the alternatives overlay).
    pub alternatives: usize,
    /// Stacks the recipe's result display cycles through.
    pub results: Vec<ItemStack>,
}

impl RecipeEntry {
    /// Construct a hovered recipe-entry snapshot.
    pub fn new(
        id: String,
        book_id: i32,
        craftable: bool,
        alternatives: usize,
        results: Vec<ItemStack>,
    ) -> Self {
        Self {
            id,
            book_id,
            craftable,
            alternatives,
            results,
        }
    }
}

/// A snapshot of the client's graphics preferences.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: local client graphics options snapshot.
pub struct ClientGraphicsOptions {
    /// Field of view in degrees, 30 to 110.
    pub fov: f32,
    /// Render distance in chunks.
    pub render_distance: i32,
    /// Simulation distance in chunks.
    pub simulation_distance: i32,
    /// Brightness, 0 to 1.
    pub brightness: f32,
    /// Frame rate limit; 260 means unlimited.
    pub max_fps: u32,
    /// Whether vertical sync is on.
    pub vsync: bool,
    /// Whether the window is fullscreen.
    pub fullscreen: bool,
    /// Whether the view bobs while walking.
    pub view_bobbing: bool,
    /// Whether smooth lighting is on.
    pub smooth_lighting: bool,
    /// Particle setting: 0 all, 1 decreased, 2 minimal.
    pub particles: u8,
    /// Entity distance scale.
    pub entity_distance: f32,
    /// Biome blend radius.
    pub biome_blend: i32,
}

/// A snapshot of the client's GUI and accessibility preferences.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: local client GUI options snapshot.
pub struct ClientGuiOptions {
    /// Requested GUI scale; 0 means automatic.
    pub gui_scale: u32,
    /// Attack indicator: 0 off, 1 crosshair, 2 hotbar.
    pub attack_indicator: u8,
    /// Whether the main hand is the left one.
    pub main_hand_left: bool,
    /// Whether the debug screen shows reduced information.
    pub reduced_debug_info: bool,
    /// Current `advancedItemTooltips` preference, toggled with F3+H.
    /// This is the user's preference, independent of a tooltip request's advanced flag.
    pub advanced_item_tooltips: bool,
    /// Whether the high contrast resource pack is on.
    pub high_contrast: bool,
    /// Whether subtitles are shown.
    pub show_subtitles: bool,
    /// Multiplier for how long subtitles and toasts stay.
    pub notification_display_time: f32,
    /// Opacity of the background behind text, 0 to 1.
    pub text_background_opacity: f32,
    /// The "Text Background: Chat only" switch (`backgroundForChatOnly`, on by default): only
    /// chat takes [`Self::text_background_opacity`]; every other backdrop keeps its caller's
    /// default. [`Self::background_opacity`] and [`Self::background_color`] resolve it.
    pub background_for_chat_only: bool,
    /// Menu background blur radius.
    pub menu_blur: i32,
    /// Distortion / screen effect intensity scale (`Options.screenEffectScale`, 0 to 1).
    pub screen_effect_scale: f32,
    /// How far the camera tilts when the player is hurt, 0 (off) to 1 (`damageTiltStrength`,
    /// the Damage Tilt accessibility option): the factor of vanilla's own hurt tilt, so a mod's
    /// camera shake can scale with it as that tilt does.
    pub damage_tilt_strength: f64,
}

impl ClientGuiOptions {
    /// `Options.getBackgroundOpacity(default)`: the opacity of a text backdrop whose own default
    /// is `default_opacity` (0.0 for titles, 0.3 and 0.4 for the scoreboard and tab list):
    /// that default while [`Self::background_for_chat_only`] is on, the player's
    /// [`Self::text_background_opacity`] otherwise.
    pub fn background_opacity(&self, default_opacity: f32) -> f32 {
        if self.background_for_chat_only {
            default_opacity
        } else {
            self.text_background_opacity
        }
    }
    /// `Options.getBackgroundColor(default)`: black ARGB with [`Self::background_opacity`]'s
    /// alpha (`ARGB.colorFromFloat`, the opacity times 255 rounded down), the colour vanilla
    /// draws behind its own text.
    pub fn background_color(&self, default_opacity: f32) -> u32 {
        let alpha = (self.background_opacity(default_opacity) * 255.0).floor() as i32 as u32;
        (alpha & 255) << 24
    }
}

/// A snapshot of the client's chat preferences.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: local client chat options snapshot.
pub struct ClientChatOptions {
    /// Which chat is shown: 0 all, 1 commands only, 2 hidden.
    pub visibility: u8,
    /// Whether colours in chat show.
    pub colors: bool,
    /// Whether links in chat are clickable.
    pub links: bool,
    /// Raw `chatOpacity` preference, 0 to 1; text opacity is `value * 0.9 + 0.1`.
    /// Background opacity is [`ClientGuiOptions::text_background_opacity`].
    pub opacity: f32,
    /// Chat scale.
    pub scale: f32,
    /// Chat width, 0 to 1 of its range.
    pub width: f32,
    /// Chat height while the chat is open, 0 to 1 of its range.
    pub height_focused: f32,
    /// Chat height while the chat is closed, 0 to 1 of its range.
    pub height_unfocused: f32,
    /// Chat line spacing.
    pub line_spacing: f32,
    /// Seconds between player chat messages showing.
    pub delay: f64,
}

/// A snapshot of the client's audio preferences.
#[derive(Clone, Copy, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: local client audio options snapshot.
pub struct ClientAudioOptions {
    /// Master volume, 0 to 1.
    pub master_volume: f32,
}

// no wire: borrowed call-scoped view; transport uses owned snapshots rather than serializing references.
/// Borrowed humanoid inputs at arm-pose extraction, shared by players and mobs.
/// Poses are in main/off-hand order, before listeners answer; item declarations
/// are already included. Model-specific animation may subsequently adjust the arms.
// exhaustive: the engine builds this read-only view
pub struct HumanoidRenderState<'a> {
    /// Stack held in the main hand; empty stacks are absent.
    pub main_hand: Option<&'a ItemStack>,
    /// Stack held in the off hand; empty stacks are absent.
    pub off_hand: Option<&'a ItemStack>,
    /// Whether the entity's main arm is its left arm.
    pub main_arm_left: bool,
    /// Whether the entity is currently using an item.
    pub is_using_item: bool,
    /// Hand currently using an item, absent when no item is in use.
    pub use_hand: Option<Hand>,
    /// Elapsed item-use ticks at extraction.
    pub ticks_using_item: i32,
    /// Animation of the item currently being used.
    pub use_animation: UseAnimation,
    /// Whether the entity is swinging an arm (`LivingEntity.isSwinging`, the swing state
    /// itself, not the interpolated animation progress), as extracted for this draw. Both
    /// hands see the same flag, from the first tick of a swing. False for armor stands.
    pub is_swinging: bool,
    /// Selected main-hand pose before any hook answers.
    pub main_arm_pose: ArmPose,
    /// Selected off-hand pose before any hook answers.
    pub off_arm_pose: ArmPose,
}

// no wire: borrowed call-scoped view; transport uses owned snapshots rather than serializing references.
/// Context and adjustable pose for a first-person hand render.
///
/// Translation is in blocks and rotation is in degrees (pitch, yaw, roll).
/// The renderer applies the transform before the ordinary hand and item poses.
// exhaustive: the game builds it with a literal; mods only read it
#[derive(Clone)]
pub struct HandRender<'a> {
    /// The UUID of the player whose hand is drawn.
    pub player: u128,
    /// The network id of that player.
    pub player_entity_id: i32,
    /// Which hand is drawn.
    pub hand: Hand,
    /// The stack shown in the hand; `None` for the empty main-hand arm.
    pub stack: Option<&'a ItemStack>,
    /// The fraction of the current tick elapsed, 0 to 1.
    pub partial: f32,
    /// The player pitch interpolated for this frame, in degrees.
    pub interpolated_pitch: f32,
    /// The swing progress, 0 to 1.
    pub swing: f32,
    /// The inverse equip height, including the swap animation scale.
    pub equip: f32,
    /// Vanilla packed light at the eyes (`LightCoordsUtil.pack`: block << 4 | sky << 20).
    pub packed_light: u32,
    /// A mod-set offset in blocks; applied before the hand is drawn.
    pub translation: [f32; 3],
    /// A mod-set rotation as pitch, yaw and roll in degrees.
    pub rotation: [f32; 3],
    /// A mod-set uniform scale; 1 leaves the size alone.
    pub scale: f32,
}

/// How a sound fades with distance (`SoundInstance.Attenuation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
// no wire: local client sound attenuation mode.
pub enum SoundAttenuation {
    /// Heard at full volume everywhere.
    None,
    /// Fades linearly to silence at the sound's range.
    Linear,
}

/// A sound about to play, for `play_sound` (`SoundInstance`'s own settings:
/// vanilla's `getIdentifier`, `getSource`, `getVolume`, `getPitch`, `getX/Y/Z`,
/// `isLooping`, `getDelay`, `getAttenuation` and `isRelative`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: local client sound playback request and hook record.
pub struct SoundPlay {
    /// The sound event (`minecraft:entity.pig.ambient`).
    pub identifier: String,
    /// The mixer group it plays on.
    pub source: SoundSource,
    /// Finite base volume, before sound-file scaling and `SoundEngine.calculateVolume`.
    /// A volume above 1 can increase attenuation distance before the final volume is clamped.
    pub volume: f32,
    /// Finite base pitch; 1.0 is unchanged before sound-file scaling. The engine clamps the
    /// scaled pitch (`SoundEngine.calculatePitch`).
    pub pitch: f32,
    /// Where it plays, in world blocks or as an offset from the listener when `relative`.
    pub position: [f64; 3],
    /// It restarts when it ends.
    pub looping: bool,
    /// A positive value schedules a repeat that many ticks after a looping sound ends.
    /// Zero or a negative value loops automatically (`SoundEngine.requiresManualLooping`).
    pub delay: i32,
    /// How it fades with distance.
    pub attenuation: SoundAttenuation,
    /// Its position is an offset from the listener, wherever they move.
    pub relative: bool,
    /// How the mixer shapes it: its own gain, filters and reverb sends ([`SoundEffects`], with
    /// every field's range). [`SoundEffects::NONE`] by default, which changes nothing.
    ///
    /// Set at the play (`play_local_sound`, or a `play_sound` edit with `starting` true), and
    /// changed afterwards only on the live refresh of a ticking sound (a `play_sound` edit with
    /// `starting` false, once a tick). A sound that doesn't tick keeps the effects it started
    /// with until it ends: nothing changes them after it starts. A value out of range refuses
    /// the play or the edit ([`SoundEffects::valid`]).
    pub effects: SoundEffects,
    /// Optional seed for choosing the sound variant (`RandomSource.create(seed)`).
    ///
    /// `Some(seed)` seeds the sound instance's random with `seed` (`LegacyRandomSource(seed)`)
    /// without drawing from the client level's random stream. `None` (the default of
    /// [`SoundPlay::ui`] and [`SoundPlay::at`]) lets the engine supply the random: positioned
    /// plays (`!relative`) draw `ClientLevel.random.nextLong()` at the `play_local_sound` call
    /// while a client level is loaded (matching `ClientLevel.playLocalSound`), and relative
    /// plays (`relative`, such as [`SoundPlay::ui`]) use an unseeded random (matching
    /// `SimpleSoundInstance.forUI`) without advancing `ClientLevel.random`. With no client
    /// level loaded, a positioned play is unseeded too and draws from no stream.
    pub seed: Option<i64>,
}

/// How the mixer shapes one sound ([`SoundPlay::effects`]): a gain, a low-pass and a high-pass on
/// the sound heard directly, and how much of it goes to each of three shared reverbs. A muffled
/// sound behind a wall takes a low `lowpass` and some `direct` away; a sound in a cave sends to
/// `cavern`. Every change glides over one output buffer, so moving them each tick never clicks.
/// [`SoundEffects::NONE`] changes nothing, and a sound with it plays exactly as without effects.
///
/// Every field's valid range, inclusive at both ends:
///
/// | field | range | off / open |
/// | --- | --- | --- |
/// | `gain` | 0 to 1 | 1 |
/// | `direct` | 0 to 1 | 1 |
/// | `lowpass` | 20 to 20000 Hz | 20000 (open) |
/// | `highpass` | 0 to 20000 Hz | 0 (off) |
/// | `room`, `hall`, `cavern` | 0 to 1 | 0 (no send) |
/// | `reverb_lowpass` | 20 to 20000 Hz | 20000 (open) |
///
/// The cutoffs are in hertz whatever the output's sample rate, so the same value is valid on
/// every device. NaN, infinities and anything outside a range are refused, never clamped
/// ([`SoundEffects::valid`]): the `play_sound` edit at the start, the live refresh of a ticking
/// sound and `play_local_sound` all run that one check, and a refused value plays nothing (or
/// stops a live sound). Inside the mixer, a direct-sound cutoff above the output's Nyquist frequency
/// (half its sample rate; the mixer stops at 0.49 of the rate) works as that limit: on a 32 kHz
/// output, `lowpass` 18000 filters as 15680 would. That limit depends on the device, not on the
/// value, and is not a refusal.
///
/// A plain value with no sound id in it, so other audio may take the same type later.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
// no wire: local client mixer filter and reverb settings.
pub struct SoundEffects {
    /// The whole sound's level, direct and sent, 0 to 1, after its volume and distance. It
    /// doesn't change how far the sound carries.
    pub gain: f32,
    /// The level of the sound heard directly, 0 to 1; the sends keep theirs. Lower it for a
    /// sound heard only around a corner or through a wall.
    pub direct: f32,
    /// The direct sound's low-pass cutoff in hertz, 20 to 20000, independent of the output
    /// rate: at 20000 it is open (no filter). A two-pole Butterworth (12 dB per octave).
    pub lowpass: f32,
    /// The direct sound's high-pass cutoff in hertz, 0 to 20000, independent of the output
    /// rate: at 0 it is off (no filter). A two-pole Butterworth (12 dB per octave).
    pub highpass: f32,
    /// The send to the small room's reverb, 0 to 1: 0.6 s to fall 60 dB, damped above 7000 Hz
    /// (a house, a corridor).
    pub room: f32,
    /// The send to the hall's reverb, 0 to 1: 1.8 s to fall 60 dB, damped above 4500 Hz (a
    /// large build, a ravine).
    pub hall: f32,
    /// The send to the cavern's reverb, 0 to 1: 4.0 s to fall 60 dB, damped above 3000 Hz (a
    /// deep cave).
    pub cavern: f32,
    /// The sends' low-pass cutoff in hertz, 20 to 20000, independent of the output rate: at
    /// 20000 it is open. A one-pole low-pass (6 dB per octave) on what goes to the reverbs.
    pub reverb_lowpass: f32,
}

impl SoundEffects {
    /// No effects: full level, filters open, no reverb.
    pub const NONE: Self = Self {
        gain: 1.0,
        direct: 1.0,
        lowpass: 20_000.0,
        highpass: 0.0,
        room: 0.0,
        hall: 0.0,
        cavern: 0.0,
        reverb_lowpass: 20_000.0,
    };

    /// Every value is a finite number in its range: `gain`, `direct`, `room`, `hall` and
    /// `cavern` 0 to 1; `lowpass` and `reverb_lowpass` 20 to 20000 Hz; `highpass` 0 to 20000 Hz
    /// (all inclusive). False for NaN, an infinity or anything outside; nothing is clamped. The
    /// one check behind the `play_sound` edit, the live refresh of a ticking sound and
    /// `play_local_sound`. The ranges don't depend on the output's sample rate.
    pub fn valid(&self) -> bool {
        let within = |v: f32, lo: f32, hi: f32| v.is_finite() && (lo..=hi).contains(&v);
        [self.gain, self.direct, self.room, self.hall, self.cavern]
            .iter()
            .all(|&v| within(v, 0.0, 1.0))
            && within(self.lowpass, 20.0, 20_000.0)
            && within(self.highpass, 0.0, 20_000.0)
            && within(self.reverb_lowpass, 20.0, 20_000.0)
    }
}

impl Default for SoundEffects {
    fn default() -> Self {
        Self::NONE
    }
}

#[cfg(test)]
#[path = "sound_effects_tests.rs"]
mod sound_effects_tests;

impl SoundPlay {
    /// Sound event `identifier` at the listener, not fading with distance, on the interface
    /// source at volume and pitch 1 (`SimpleSoundInstance.forUI`).
    pub fn ui(identifier: &str) -> Self {
        Self {
            identifier: identifier.to_owned(),
            source: SoundSource::Ui,
            volume: 1.0,
            pitch: 1.0,
            position: [0.0; 3],
            looping: false,
            delay: 0,
            attenuation: SoundAttenuation::None,
            relative: true,
            effects: SoundEffects::NONE,
            seed: None,
        }
    }
    /// Sound event `identifier` at `position` on `source`, fading with distance, at volume
    /// and pitch 1 (`SimpleSoundInstance`'s positioned constructor).
    pub fn at(identifier: &str, source: SoundSource, position: [f64; 3]) -> Self {
        Self {
            identifier: identifier.to_owned(),
            source,
            volume: 1.0,
            pitch: 1.0,
            position,
            looping: false,
            delay: 0,
            attenuation: SoundAttenuation::Linear,
            relative: false,
            effects: SoundEffects::NONE,
            seed: None,
        }
    }
    /// The same sound at `volume`.
    pub fn with_volume(self, volume: f32) -> Self {
        Self { volume, ..self }
    }
    /// The same sound at `pitch`.
    pub fn with_pitch(self, pitch: f32) -> Self {
        Self { pitch, ..self }
    }
    /// The same sound shaped by `effects`.
    pub fn with_effects(self, effects: SoundEffects) -> Self {
        Self { effects, ..self }
    }
    /// The same sound with an explicit variant-selection seed (`RandomSource.create(seed)`).
    /// Playing a seeded `SoundPlay` draws nothing from `ClientLevel.random`.
    pub fn with_seed(self, seed: i64) -> Self {
        Self {
            seed: Some(seed),
            ..self
        }
    }
    /// The same sound looping, with a pause of `delay` ticks between repeats if positive.
    pub fn looping(self, delay: i32) -> Self {
        Self {
            looping: true,
            delay,
            ..self
        }
    }
}

/// A sound a client mod started with `play_local_sound`, to follow and control: `state`, `stop`,
/// `fade`, `move_to` and `set_pitch`. Each handle names one play and is never reused. Once the sound has ended, been
/// stopped or been cleared (leaving or changing levels stops every sound), the handle is stale: it
/// reads [`SoundState::Stopped`] and its writes do nothing. It stays valid across a change of
/// output device, which keeps the sounds playing.
///
/// Dropping or overwriting the handle doesn't stop the sound: keep a looping sound's handle while
/// it plays (stop it before starting another in its place), or nothing can stop it until the
/// player leaves the level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: its field is private, so mods cannot build or destructure it
// no wire: process-local handle to a client-played sound instance.
pub struct SoundRef {
    pub(crate) id: u64,
}

/// Where a mod's sound is ([`SoundRef`]'s `state`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
// no wire: local client playback state of a SoundRef.
pub enum SoundState {
    /// Not started yet: queued for the next audio update, waiting out `play_local_sound`'s
    /// `after` ticks, or between a looping sound's repeats (`SoundPlay::looping`'s `delay`).
    Waiting,
    /// Playing (`SoundEngine.isActive`).
    Playing,
    /// Over: it ended, was stopped, faded out or was cleared. It never plays again.
    Stopped,
}

/// What a mod answers to `screen_opening` (`ScreenEvent.Opening`): the screen
/// that was about to open does not. The first mod to answer wins.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
// no wire: local client screen-opening hook answer.
pub enum ScreenOpening {
    /// `Opening.setCanceled(true)`: the current screen stays open.
    Cancel,
    /// `Opening.setNewScreen(..)`: the answering mod's own screen
    /// (`Host::mod_screen_open`) opens instead, if it can open there (over the
    /// world or the title's screens, not over a book, a prompt or while a
    /// world loads; the screen that was about to open does then). Over the
    /// title, closing it returns to the title screen.
    ModScreen,
    /// `Opening.setNewScreen(..)` with a vanilla screen: `target` opens
    /// instead, as it opens on its own. A target that can't open here (a
    /// title screen in a world, a world's screen on the title or while the
    /// world loads) keeps the screen that was about to open, and the game
    /// logs it.
    Vanilla(ScreenTarget),
}

/// A vanilla screen a mod's `screen_opening` answer opens in place of the one
/// asked for (`ScreenOpening::Vanilla`): the screens that open with no
/// arguments, named after the `ScreenView.id` they open with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
// no wire: local client vanilla screen replacement target.
pub enum ScreenTarget {
    /// In a world: the pause menu (`PauseScreen`), `paused`.
    Pause,
    /// In a world: the options (`OptionsScreen`), `options`.
    Options,
    /// In a world: the player's inventory (`InventoryScreen`; the creative
    /// inventory in creative mode), `inventory` or `creative`.
    Inventory,
    /// In a world: the advancements (`AdvancementsScreen`), `advancements`.
    Advancements,
    /// In a world: the statistics (`StatsScreen`), `stats`.
    Stats,
    /// In a world: an empty chat box (`ChatScreen`), `chat`.
    Chat,
    /// On the title: the title screen itself (`TitleScreen`), `title`.
    Title,
    /// On the title: the world list (`SelectWorldScreen`; Create New World
    /// when there is no world), `world_select`.
    WorldSelect,
    /// On the title: Create New World (`CreateWorldScreen`), `world_create`.
    WorldCreate,
    /// On the title: the server list (`JoinMultiplayerScreen`), `multiplayer`.
    Multiplayer,
    /// On the title: Add Server (`EditServerScreen` for a new server),
    /// `add_server`; it returns to the server list.
    AddServer,
    /// In a world or on the title: Video Settings (`VideoSettingsScreen`), `video_settings`.
    VideoSettings,
    /// When HDR output is active on the current renderer: the fullscreen HDR calibration wizard,
    /// `hdr_calibration`. Refused when HDR output is inactive.
    HdrCalibration,
    /// On the title: Direct Connection (`DirectJoinServerScreen`),
    /// `direct_connect`; it returns to the server list.
    DirectConnect,
}

// no wire: toggle geometry is chosen by the client screen factory.
/// Where a mod menu's recipe-book toggle sits: `x` GUI pixels right of the menu's left edge and
/// `y` below the line `from` names. Vanilla screens place theirs either way:
/// `leftPos + 5, topPos + 34` is `x: 5.0, y: 34.0, from: Menu`, and
/// `leftPos + 5, height / 2 - 49` is `x: 5.0, y: -49.0, from: ScreenCentre`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
// exhaustive: mods build it with a literal and the game reads every field
pub struct RecipeBookToggle {
    /// Pixels right of the menu's left edge.
    pub x: f32,
    /// Pixels below the line `from` names; negative above it.
    pub y: f32,
    /// What `y` counts from.
    pub from: ToggleOrigin,
}

// no wire: the toggle's coordinate origin is used only by client layout.
/// The line a recipe-book toggle's `y` counts from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// exhaustive: the two lines vanilla's screens measure from, matched without a wildcard
pub enum ToggleOrigin {
    /// The menu's top edge.
    #[default]
    Menu,
    /// The window's vertical centre, as vanilla's `height / 2` (integer division, so an odd
    /// window height rounds down).
    ScreenCentre,
}

/// The stable identifier reported by screen hooks for an observed screen.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: local client screen hook identifier.
pub struct ScreenId {
    /// The same identifier as [`ScreenView::id`], such as `inventory` or `paused`.
    pub id: String,
}

/// The sign the sign editor is on (`ScreensClientHost::sign_editor`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: local client sign-editor state snapshot.
pub struct SignEditView {
    /// The block position of the sign being edited.
    pub pos: BlockPos,
    /// Whether the side being edited is the sign's front (`true`) or back (`false`).
    pub front: bool,
}

/// What a [`ScreenRegion`] is: one of the parts vanilla 26.3 draws outside a container screen's panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub enum ScreenRegionKind {
    /// The open recipe book's panel (`RecipeBookComponent`, 147 x 166, left of the container's window).
    RecipeBook,
    /// The open recipe book's column of category tabs (`RecipeBookTabButton`s at `xPosTab`, 35 x 27 each, 27 apart),
    /// left of its panel; as tall as the tabs the book shows.
    RecipeBookTabs,
    /// One tab of the creative inventory (`CreativeModeInventoryScreen.extractTabButton`, 26 x 32),
    /// above or below its panel: one region per tab drawn.
    CreativeTab,
    /// The active effects beside the inventory (`EffectsInInventory`), as wide and tall as they draw (compact or
    /// full rows), after `render_inventory_mob_effects` moved or resized them.
    Effects,
}

/// A region of the open screen that the game itself draws outside its container panel ([`ScreenView::rect`]), in
/// GUI pixels from the window's top left, as `[x, y, width, height]`.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub struct ScreenRegion {
    /// What the game draws there.
    pub kind: ScreenRegionKind,
    /// Where: `[x, y, width, height]` in GUI pixels.
    pub rect: [f32; 4],
}

impl ScreenRegion {
    /// A region of `kind` at `rect` (`[x, y, width, height]` in GUI pixels).
    pub const fn new(kind: ScreenRegionKind, rect: [f32; 4]) -> Self {
        Self { kind, rect }
    }
}

// no wire: borrowed call-scoped view; transport uses owned snapshots rather than serializing references.
/// The open screen, for the screen hooks (`screen_render_post`, the
/// mouse ones `screen_mouse_button_pressed_pre`, `..._released_pre` and
/// `screen_mouse_scrolled_pre`, and the key ones
/// `screen_key_pressed_pre` and `screen_char_typed_pre`): what
/// it is, its menu and title, where its container panel is, how many slots its
/// menu has, and where the mouse and the frame's partial tick are.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct ScreenView<'a> {
    /// One id per `Screen` (`Screen::id`): `inventory`, `creative`, `paused`,
    /// `stats`, `options`, `win`… Stable across releases, so a mod can match
    /// on it. Every container, station and mod window draws on the inventory
    /// screen and so reports `inventory`: tell them apart by `menu` and
    /// `title` (both None on a window the client opened itself) and by
    /// `slots`. The title's own screens report theirs: `title`,
    /// `world_select`, `world_create`, `world_create_flat`, `world_edit`,
    /// `multiplayer`, `add_server`, `direct_connect`…, with no menu, no title
    /// and no slots.
    pub id: &'static str,
    /// The mod whose own screen this view represents when `id == "mod"`, or
    /// `None` for vanilla, title, and overlay screens.
    ///
    /// Carries the owning mod id of the receiving screen snapshot even if a
    /// handler closed it or opened another mod's screen before a Post or
    /// Closing hook ran. Prefer `event.screen.mod_screen` over live
    /// [`crate::ClientHost::mod_screen`] when identifying the screen an event
    /// targeted.
    pub mod_screen: Option<&'a str>,
    /// The type id of the menu the server opened for this screen
    /// (`minecraft:generic_9x3`, `minecraft:furnace`, a mod's own id; a mount's
    /// inventory is `sunrise:mount<n>`). None on a screen without one (the
    /// client's own inventory, creative, the pause menu, stats…) and for a
    /// menu type the client does not know.
    pub menu: Option<&'a str>,
    /// The title the server gave the open menu, if it has one: the component
    /// itself, borrowed as an owned API component tree.
    /// None when the server gave none, on a screen the client opened, and
    /// while playing.
    pub title: Option<&'a Text>,
    /// The screen's container panel in GUI pixels, `[x, y, width, height]`;
    /// the whole window for a screen with none. The panel is where the game
    /// draws the window: 176 wide for most, wider for the merchant and the
    /// beacon, a mod screen's own size for a mod's.
    pub rect: [f32; 4],
    /// The slots the open menu has, as `Game::slots` counts them: the player
    /// inventory's 36, then the container's, the station's, the mod screen's
    /// or the crafting grid's (a screen with no menu of its own still counts
    /// the inventory menu's). Counted, not listed.
    pub slots: usize,
    /// The pointer in GUI pixels (`Screen.mouseX`, `mouseY`, from the
    /// window's top left), as `cursor` gives it: for hover highlights.
    pub mouse: [f32; 2],
    /// This frame's partial tick (`getGameTimeDeltaPartialTick(false)`, 0 to
    /// 1): what the screen draws animation against.
    pub partial_tick: f32,
    /// What the game draws outside `rect`: the book panel and tabs, creative tabs,
    /// and inventory effects. Render.Post sees the current draw, or an empty slice if
    /// Pre canceled it. Input and the earlier render phases see the last published draw
    /// for the screen. Opening, closing, init, screen room and the inventory-effects
    /// layout hook see an empty slice. Hidden regions and areas drawn by other mods
    /// are not included.
    pub regions: &'a [ScreenRegion],
}

/// A camera-local visual light, with no gameplay light or shadow writes.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
// no wire: local client camera-space visual light.
pub struct ColoredLight {
    /// The light's position in blocks.
    pub at: [f64; 3],
    /// The colour as `0xRRGGBB`.
    pub rgb: u32,
    /// How far it reaches, in blocks.
    pub radius: f32,
    /// The light's strength.
    pub intensity: f32,
}

impl ColoredLight {
    /// A light at `at` in `rgb`, reaching `radius` blocks at strength `intensity`.
    pub const fn new(at: [f64; 3], rgb: u32, radius: f32, intensity: f32) -> Self {
        Self {
            at,
            rgb,
            radius,
            intensity,
        }
    }
}

// no wire: screen geometry is constructed and consumed in the client window.
/// Layout for a window's [`crate::MenuScreen`]: its size, where
/// each of the container's slots is (`Slot.x`, `Slot.y`), and the player
/// inventory's first row (vanilla's is 84; the hotbar is 58 below it) and
/// left column, from its top left. The screen controls client presentation
/// and per-slot active/visibility state (`Slot.isActive()`); server-side
/// placement and pickup rules belong to the menu and its `MenuPart`.
#[derive(Clone, Debug, Default, PartialEq)]
// exhaustive: mods build it with a literal and the game reads every field
pub struct MenuScreenLayout {
    /// Positive finite width in GUI pixels. Vanilla's container screens are 176 wide.
    pub width: f32,
    /// Positive finite height in GUI pixels; vanilla's is 166.
    pub height: f32,
    /// Slot geometry at its original backing index. `Some(slot)` shows the slot
    /// initially; `None` (including omitted trailing entries) marks an initially
    /// inactive/hidden slot (`Slot.isActive()`) that can be activated later with
    /// [`crate::prelude::ScreensClientHost::set_screen_slot`]. Don't compact this
    /// list; there are no entries past the backing.
    pub slots: Vec<Option<ScreenSlot>>,
    /// The y of the player inventory's first row; vanilla's is 84.
    pub inventory_y: f32,
    /// The inventory's left column (vanilla's is 8).
    pub inventory_x: f32,
    /// Top left of the armour column, head first with each slot 18 below the last, when the
    /// menu type declares `player_equipment` (`InventoryMenu`'s is `[8, 8]`); unused otherwise.
    /// An empty armour slot shows vanilla's empty-slot sprite for its piece.
    pub armor_x: f32,
    /// See [`Self::armor_x`].
    pub armor_y: f32,
    /// Top left of the off-hand slot when the menu type declares `player_equipment`
    /// (`InventoryMenu`'s is `[77, 62]`); unused otherwise. Empty, it shows the shield sprite.
    pub offhand_x: f32,
    /// See [`Self::offhand_x`].
    pub offhand_y: f32,
    /// Title label position in GUI pixels from the screen's top-left corner.
    /// `None` uses vanilla's `[8, 6]`. Ignored when `own_labels` is true.
    pub title_label: Option<[f32; 2]>,
    /// Inventory label position in GUI pixels from the screen's top-left corner.
    /// `None` uses `[8, height - 94]`, independently of inventory slot positions.
    /// Ignored when `own_labels` is true.
    pub inventory_label: Option<[f32; 2]>,
    /// Sunrise leaves the title and inventory label for the screen's draw callback.
    pub own_labels: bool,
    /// Leave the background to the screen's draw callback, omitting the
    /// default panel and slot frames.
    pub own_background: bool,
    /// The registered recipe book hosted beside this menu. Its declarations must
    /// target this menu; no panel is enabled until authoritative settings arrive.
    /// If the menu declares a book with `MenusRegistrar::menu_recipe_book`, this
    /// field must name that book. Otherwise the book is optional and display-only.
    pub recipe_book: Option<crate::RecipeBookTypeKey>,
    /// Optional 20 × 18 recipe-book toggle position, from this menu's left and, per
    /// [`RecipeBookToggle::from`], its top or the window's centre.
    /// The screen author reserves this area, as vanilla screen templates do.
    /// Without an anchor the engine uses an external gutter; if none fits,
    /// the book is refused with a diagnostic while the menu remains usable.
    pub recipe_book_toggle: Option<RecipeBookToggle>,
    /// The recipe book's result ghost gets a 24 × 24 frame, vanilla's
    /// `AbstractRecipeBookScreen.isBiggerResultSlot` for a crafting-table-sized result. Off by
    /// default.
    pub recipe_book_big_result: bool,
}

// no wire: a slot's coordinates and empty icon are local screen presentation.
/// One visible container slot, including vanilla's `Slot.getNoItemIcon`.
/// Its index in [`MenuScreenLayout::slots`] is the menu's backing index.
#[derive(Clone, Debug, Default, PartialEq)]
// exhaustive: mods declare both geometry and the optional empty-slot sprite
pub struct ScreenSlot {
    /// Top-left in GUI pixels relative to the screen.
    pub position: [f32; 2],
    /// GUI sprite identifier, such as `minecraft:container/slot/ingot`.
    /// Drawn at 16 × 16 only when the displayed stack is empty, including
    /// quick-craft previews. Unknown sprites draw the missing texture,
    /// matching vanilla's `Slot.getNoItemIcon`.
    pub no_item_icon: Option<String>,
}

/// An item the panel shows (`panel_items`): its id
/// (`minecraft:diamond`), a count (1 draws none) and its components beyond
/// the item's own, in vanilla's item syntax, or "".
#[derive(Clone, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: local client item-panel display stack.
pub struct Stack {
    /// The item identity, resolved once at load.
    pub item: ItemKey,
    /// How many are in the stack.
    pub count: u32,
    /// The stack's data components, as the game's JSON form.
    pub components: String,
}

/// How a mod's item panel (`panel_items`) looks (`panel_style`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
// no wire: local client item-panel visual style.
pub enum PanelStyle {
    /// The recipe book's page arrows and a plain search box (the default).
    #[default]
    RecipeBook,
    /// A recipe viewer's: square page buttons on a bar over the items and
    /// the viewer's search box, as Sunrise's Recipes panel draws them.
    Viewer,
    /// JEI's look on Minecraft 1.12: the items flush with the screen's right
    /// edge under a row of square page buttons that always shows (they wrap
    /// around), the viewer's search box at the foot of the screen with a
    /// settings button beside it that opens the mod's page in Options > Mods,
    /// and a whole slot lit under the pointer.
    Classic {
        /// The search box under the window when there is room below it (JEI's
        /// "center search bar"), else under the items.
        centred_search: bool,
        /// Lay the panel out beside a window at least this wide, centred on
        /// the screen (a recipe screen the mod draws over the container);
        /// 0 for the container's own.
        window_width: u16,
    },
}

/// What the player did on a native mod's panel (`panel_event`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
// no wire: local client item-panel interaction event.
pub enum PanelEvent {
    /// A click on an item of the panel, by its index in
    /// `panel_items`' list: a right click as it goes down, a left click as
    /// it comes up without having become a drag (`Dropped`), or as it goes
    /// down while a stack is carried.
    Clicked {
        /// The item's index in the panel's list.
        index: u32,
        /// Whether it was a right click.
        right: bool,
    },
    /// The search box's text, each time it changes: the player's edit, or
    /// the owner's own `panel_search` once its box draws. The same event for
    /// both, so the filter changes in one place.
    Search(String),
    /// A physical key (`key.keyboard.r`) went down
    /// while the pointer was on an item: a slot of the screen's, or the
    /// panel's.
    Key {
        /// The key's name, such as `key.keyboard.r`.
        key: String,
        /// The item the pointer was on.
        stack: Stack,
    },
    /// Click on a recipe slot or extra well (`panel_recipes`), numbered over post-truncation lists; unresolved item slots and `WellIcon::Item` wells do not fire.
    SlotClicked {
        /// The recipe's index in the panel's list.
        recipe: u32,
        /// Post-truncation index in the recipe: kept `slots`, then kept `results`, then kept `extra_inputs`, then kept `extra_outputs`.
        slot: u32,
        /// Shown item stack, or `None` for a non-item extra well; unresolved item slots and `WellIcon::Item` wells do not fire.
        stack: Option<Stack>,
        /// Whether it was a right click.
        right: bool,
    },
    /// The action button of the recipe at this index of the `panel_recipes`
    /// page.
    Action(u32),
    /// The player turned the `panel_recipes` page: the index of the first
    /// recipe now shown.
    Page(u32),
    /// The `panel_recipes` page's back button; the mod decides what follows
    /// (`panel_recipes(mod_id, None)` shows the items again).
    Back,
    /// The player picked the tab at this index of the `panel_recipes` page's
    /// `tabs`.
    Tab(u32),
    /// The player dragged an item off the panel's `panel_items` list and let
    /// go of it outside the panel, over the open screen (JEI's ghost
    /// ingredient drag). A drag starts once the pointer moves 4 GUI pixels
    /// with the left button held on an item; until then the press is a
    /// click, which comes as `Clicked` on its release while the list still
    /// has that item at its index. The press belongs to the menu open when it
    /// went down: dropping it back on the panel, Escape, the window losing
    /// focus, and that menu closing or being replaced cancel it, and a
    /// screen hook that cancels the release drops it; none of these sends
    /// anything. The game moves nothing and no screen hears the release:
    /// the mod decides what the drop does (a filter slot of a menu it knows,
    /// say) and checks it on its own server.
    Dropped {
        /// The dragged item, as the mod sent it.
        stack: Stack,
        /// Where it was let go, in GUI pixels from the window's top left
        /// (`Screen.mouseX`, as `ScreenView::mouse` gives it).
        x: f32,
        /// As `x`, down from the top.
        y: f32,
    },
}

/// The client's ordinary crosshair hit (`Minecraft.hitResult`), within the
/// current interaction ranges. Entity handles belong to the current client
/// level's epoch, including dragon parts; a replacement level invalidates them.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
// no wire: local client crosshair hit snapshot.
pub enum CrosshairTarget {
    /// The crosshair is on a block.
    Block {
        /// The block's position.
        pos: BlockPos,
        /// The block's state.
        state: BlockState,
        /// Where on the block the ray hit.
        hit: BlockHit,
    },
    /// The crosshair is on an entity.
    Entity {
        /// The entity under the crosshair.
        entity: EntityRef,
        /// The hit point in blocks.
        point: [f64; 3],
    },
}

/// One boss bar the client shows (vanilla's `LerpingBossEvent`), as
/// `customize_boss_event_progress` reads it. Any bar the server sends: mob,
/// raid and `/bossbar` ones alike.
#[derive(Clone, Debug, PartialEq)]
// exhaustive: the game builds it with a literal; mods only read it
// no wire: local client boss-bar render snapshot.
pub struct ClientBossBar {
    /// The bar's UUID, as the server's boss event packets name it.
    pub uuid: u128,
    /// The title drawn above the bar.
    pub name: Text,
    /// The fill drawn this frame, 0 to 1 (`getProgress`, eased toward the
    /// server's value).
    pub progress: f32,
    /// The bar's color.
    pub color: BossBarColor,
    /// The notches drawn over it.
    pub overlay: BossBarOverlay,
    /// Whether it darkens the sky (`shouldDarkenScreen`).
    pub darken_screen: bool,
    /// Whether it plays the boss music (`shouldPlayBossMusic`).
    pub play_boss_music: bool,
    /// Whether it thickens the fog (`shouldCreateWorldFog`).
    pub create_world_fog: bool,
}

/// What the player used last to navigate a screen (`net.minecraft.client.InputType`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
// no wire: local client UI input-type state.
pub enum InputType {
    /// No input recorded yet.
    #[default]
    None,
    /// Mouse click (`MouseHandler.onButton`).
    Mouse,
    /// Arrow-key navigation (`Screen.keyPressed`).
    KeyboardArrow,
    /// Tab / Shift+Tab navigation (`Screen.keyPressed`).
    KeyboardTab,
}

impl InputType {
    /// Whether the last input type was mouse (`InputType.isMouse`).
    pub fn is_mouse(self) -> bool {
        self == Self::Mouse
    }
    /// Whether the last input type was keyboard navigation (`InputType.isKeyboard`).
    pub fn is_keyboard(self) -> bool {
        matches!(self, Self::KeyboardArrow | Self::KeyboardTab)
    }
}

/// The currently focused widget on the open screen
/// (`ContainerEventHandler.getCurrentFocusPath()` + `AbstractSliderButton.canChangeValue`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
// no wire: local client UI focus snapshot.
pub struct ScreenFocus {
    /// Bounding rectangle `[x, y, width, height]` in GUI pixels (`ScreenRectangle`).
    pub rect: [f32; 4],
    /// Whether the focused widget is a slider currently taking horizontal arrow edits
    /// (`AbstractSliderButton.canChangeValue`).
    pub slider_editing: bool,
    /// The focused child (`ContainerEventHandler.getFocused`) as
    /// [`ScreenWidgets::children`](crate::ScreenWidgets::children) lists it, so a mod compares
    /// it with its own widgets' ids. A mounted widget is named by its own id, even when another
    /// widget has the same rectangle; a widget inside a mounted container is reported as the
    /// container. One of the screen's own widgets is named when exactly one listed child of the
    /// screen's own is drawn at the focused rectangle. `None` for focus on something that is not
    /// a listed child, such as an inventory slot or a list row.
    pub widget: Option<ScreenWidgetId>,
}

impl ScreenFocus {
    /// Construct a focus snapshot from its GUI rectangle and slider-edit state, naming no child;
    /// name one with [`with_widget`](Self::with_widget).
    pub fn new(rect: [f32; 4], slider_editing: bool) -> Self {
        Self {
            rect,
            slider_editing,
            widget: None,
        }
    }

    /// The same snapshot naming `widget` as the focused child.
    pub fn with_widget(mut self, widget: Option<ScreenWidgetId>) -> Self {
        self.widget = widget;
        self
    }
}

/// One scrollable area drawn on the open screen (`AbstractScrollArea`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
// no wire: local client UI scroll-area geometry.
pub struct ScreenScrollArea {
    /// Bounding rectangle `[x, y, width, height]` in GUI pixels (`getRectangle`).
    pub rect: [f32; 4],
    /// Current vertical scroll offset in GUI pixels (`scrollAmount`).
    pub scroll_amount: f32,
    /// Maximum vertical scroll offset in GUI pixels (`maxScrollAmount`).
    pub max_scroll_amount: f32,
}

impl ScreenScrollArea {
    /// Construct a scroll-area snapshot.
    pub fn new(rect: [f32; 4], scroll_amount: f32, max_scroll_amount: f32) -> Self {
        Self {
            rect,
            scroll_amount,
            max_scroll_amount,
        }
    }
    /// Whether this area can still scroll upward toward `0.0` (`AbstractScrollArea.scrollAmount`).
    pub fn can_scroll_up(&self) -> bool {
        self.scroll_amount > 0.0
    }
    /// Whether this area can still scroll downward toward `max_scroll_amount` (`AbstractScrollArea`).
    pub fn can_scroll_down(&self) -> bool {
        self.scroll_amount < self.max_scroll_amount
    }
}

/// Container slots (`AbstractContainerMenu.slots`) and scrollable regions
/// (`AbstractScrollArea`) drawn on the open screen.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
// no wire: local client UI target geometry.
pub struct ScreenTargets {
    /// Container or creative inventory slot rectangles `[x, y, width, height]` in GUI pixels.
    pub slots: Vec<[f32; 4]>,
    /// Scrollable regions on the current screen.
    pub scroll_areas: Vec<ScreenScrollArea>,
}

impl ScreenTargets {
    /// Construct a targets snapshot.
    pub fn new(slots: Vec<[f32; 4]>, scroll_areas: Vec<ScreenScrollArea>) -> Self {
        Self {
            slots,
            scroll_areas,
        }
    }
}
