//! Control-socket commands for agents and scripts that play the game: read
//! the world, the player, the inventory and the open screen as JSON, and act
//! like a player (walk, look, break, place, use, click buttons). Actions that
//! take time run as a task advanced every frame and reply when they finish or
//! time out, so `sunrise-ctl break 10 64 3` returns what the block dropped.

use sunrise_client_gameplay::agent_navigation as navigation;

use super::Screen;
#[cfg(feature = "client")]
use super::event_loop::EventLoopCtl;
use navigation::{Cell, Node, Plan, Progress};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::mpsc::Sender,
    time::{Duration, Instant},
};
use sunrise_client::actions::Action;
use sunrise_client::held::Source;
use sunrise_client::{block_entity_anim::Ticker, widgets};
use sunrise_core::geometry::Vec3;
use sunrise_core::{jmath, mth};
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::integrated_link::NO_ANSWER;
use sunrise_gameplay_common::game::owner_link::{ControlRequest, OwnerRequest};
use sunrise_items::items::ItemStack;
use sunrise_level::fast_hash::{FxHashMap, FxHashSet};
use sunrise_sim::mobs::{Species, villager::VILLAGER_TYPES};
use sunrise_world::registry::BlockStateId;
use winit::{
    event::{DeviceId, ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent},
    keyboard::KeyCode,
};

pub(in crate::game) const HELP: &[&str] = &[
    "state                          player, world, screen and crosshair target in one reply",
    "looking-at                     the block or entity under the crosshair (distance, face)",
    "entities [RADIUS] [TYPE]       mobs, dropped items and orbs near the player, nearest first",
    "block X Y Z                    the block state at a position",
    "blocks X1 Y1 Z1 X2 Y2 Z2       the non-air blocks of a box (at most 32768 blocks)",
    "light X1 Y1 Z1 X2 Y2 Z2        the stored sky and block light of a box (at most 32768 blocks)",
    "find-block BLOCK [RADIUS]      the nearest loaded blocks of a kind (default radius 32)",
    "inventory                      hotbar, main inventory, armor, offhand and carried stack",
    "screen                         the open screen or menu, its slots and its buttons",
    "messages [N]                   recent chat and system messages, title and action bar",
    "move DIR SECONDS [--sprint] [--sneak] [--jump]  walk forward|back|left|right",
    "jump                           jump once",
    "goto X Y Z [--near R] [--sprint] [--direct] [--timeout S]  walk to a position along a path",
    "look-at X Y Z | look-at block X Y Z [FACE] | look-at entity ID  [--over S]",
    "turn DYAW DPITCH --over S      rotate the view with mouse motion spread over S seconds",
    "mouse-move DX DY               relative mouse motion, turned like a player's mouse",
    "attack [ID]                    swing at the target (after looking at entity ID)",
    "break X Y Z [--timeout S]      mine a block until it breaks; reports drops and pickups",
    "place X Y Z [--item ITEM] [--sneak]  place the held (or given) item at a position",
    "interact X Y Z [FACE] [--sneak]  right-click a block (open a door, chest, crafting table...)",
    "use-item [--hold S]            right-click with the held item (eat, drink, throw, draw a bow)",
    "select SLOT|ITEM               select a hotbar slot (1-9) or the hotbar slot holding ITEM",
    "drop [all]                     drop one of the held item (all: the stack)",
    "open-inventory                 open the inventory screen",
    "click-button LABEL             click a button of the open screen or menu by its label",
    "click-at X Y [right]           click at GUI pixel X Y of the window",
    "drag-at [right] X Y X Y...     press at the first GUI point, move through the others, release",
    "scroll-at X Y STEPS            turn the wheel at GUI pixel X Y (positive scrolls up)",
    "command TEXT                   run a /command",
    "pause                          open the pause menu",
    "wait TICKS                     wait for game ticks to pass (held keys stay held)",
    "stop                           cancel the running action and release every key",
];

/// Keys the agent holds for a task (the game's movement reads these).
pub(in crate::game) const MOVE_KEYS: [KeyCode; 7] = [
    KeyCode::KeyW,
    KeyCode::KeyS,
    KeyCode::KeyA,
    KeyCode::KeyD,
    KeyCode::Space,
    KeyCode::ShiftLeft,
    KeyCode::ControlLeft,
];

/// Words of a command line: positional values and `--flag [value]` options.
#[derive(Debug, Default, PartialEq)]
pub(in crate::game) struct Args<'a> {
    pub pos: Vec<&'a str>,
    pub flags: FxHashMap<&'a str, Option<&'a str>>, // LOOKUP
}
/// Options that take a value (`--timeout 10` or `--timeout=10`).
pub(in crate::game) const VALUE_FLAGS: &[&str] =
    &["timeout", "near", "item", "radius", "hold", "face", "over"];

pub(in crate::game::client_side) fn parse_args<'a>(words: &[&'a str]) -> Args<'a> {
    let mut args = Args::default();
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        if let Some(flag) = w.strip_prefix("--") {
            if let Some((k, v)) = flag.split_once('=') {
                args.flags.insert(k, Some(v));
            } else if VALUE_FLAGS.contains(&flag) && i + 1 < words.len() {
                args.flags.insert(flag, Some(words[i + 1]));
                i += 1;
            } else {
                args.flags.insert(flag, None);
            }
        } else {
            args.pos.push(w);
        }
        i += 1;
    }
    args
}
impl Args<'_> {
    pub(in crate::game::client_side) fn has(&self, flag: &str) -> bool {
        self.flags.contains_key(flag)
    }
    pub(in crate::game::client_side) fn num(&self, flag: &str, default: f64) -> Result<f64> {
        match self.flags.get(flag) {
            Some(Some(v)) => Ok(v.parse()?),
            Some(None) => Err(format!("--{flag} needs a value").into()),
            None => Ok(default),
        }
    }
    pub(in crate::game::client_side) fn get(&self, i: usize, what: &str) -> Result<&str> {
        self.pos
            .get(i)
            .copied()
            .ok_or_else(|| format!("missing {what}").into())
    }
    pub(in crate::game::client_side) fn f64(&self, i: usize, what: &str) -> Result<f64> {
        let v = self.get(i, what)?;
        v.parse()
            .map_err(|_| format!("{what} must be a number, not {v}").into())
    }
    /// X or Z of a goto target: a whole number names a block, so aim at its
    /// center the way the player stands in it; a decimal is an exact position.
    pub(in crate::game::client_side) fn column(&self, i: usize, what: &str) -> Result<f64> {
        let v = self.f64(i, what)?;
        Ok(if whole(self.get(i, what)?) {
            v + 0.5
        } else {
            v
        })
    }
    pub(in crate::game::client_side) fn i32(&self, i: usize, what: &str) -> Result<i32> {
        let v = self.get(i, what)?;
        v.parse()
            .map_err(|_| format!("{what} must be an integer, not {v}").into())
    }
    pub(in crate::game::client_side) fn block_pos(&self, from: usize) -> Result<[i32; 3]> {
        Ok([
            self.i32(from, "X")?,
            self.i32(from + 1, "Y")?,
            self.i32(from + 2, "Z")?,
        ])
    }
}

pub(in crate::game::client_side) fn namespaced(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

pub(in crate::game) const FACES: [(&str, [i32; 3]); 6] = [
    ("down", [0, -1, 0]),
    ("up", [0, 1, 0]),
    ("north", [0, 0, -1]),
    ("south", [0, 0, 1]),
    ("west", [-1, 0, 0]),
    ("east", [1, 0, 0]),
];
pub(in crate::game::client_side) fn face_name(face: [i32; 3]) -> &'static str {
    FACES
        .iter()
        .find(|(_, d)| *d == face)
        .map_or("?", |(n, _)| n)
}
pub(in crate::game::client_side) fn face_dir(name: &str) -> Result<[i32; 3]> {
    FACES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, d)| *d)
        .ok_or_else(|| format!("unknown face {name} (down up north south west east)").into())
}
pub(in crate::game::client_side) fn add(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub(in crate::game::client_side) fn whole(v: &str) -> bool {
    !v.contains(['.', 'e', 'E'])
}
pub(in crate::game::client_side) fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}
/// Minecraft's yaw and pitch facing from `eye` towards `at` (yaw 0 faces +Z,
/// 90 faces -X; positive pitch looks down).
pub(in crate::game::client_side) fn yaw_pitch(eye: [f64; 3], at: [f64; 3]) -> (f32, f32) {
    let d = [at[0] - eye[0], at[1] - eye[1], at[2] - eye[2]];
    let horizontal = (d[0] * d[0] + d[2] * d[2]).sqrt();
    (
        (mth::atan2(-d[0], d[2]) * f64::from(mth::RAD_TO_DEG)) as f32,
        (mth::atan2(-d[1], horizontal) * f64::from(mth::RAD_TO_DEG)) as f32,
    )
}

/// The reply of `command` in a world you host or run alone: `ok` (the request
/// was delivered), its feedback lines and, from the command's result callbacks
/// (`recording_command_outcome`), `success` (any fork succeeded) and `result`
/// (the last fork's). None when no callback ran (a syntax error, an unknown
/// command, nothing served, a line refused before it ran): `success` is false
/// and `result` null.
pub(in crate::game::client_side) fn command_reply(
    chat: Vec<String>,
    outcome: Option<(bool, i32)>,
) -> Value {
    let (success, result) = outcome.map_or((false, None), |(s, r)| (s, Some(r)));
    json!({ "ok": true, "chat": chat, "success": success, "result": result })
}
pub(in crate::game::client_side) fn counts(
    items: impl Iterator<Item = ItemStack>,
) -> BTreeMap<String, i64> {
    let mut map = BTreeMap::new(); // LOOKUP
    for s in items {
        *map.entry(s.item.to_string()).or_insert(0) += i64::from(s.count);
    }
    map
}
/// Item counts that changed between two inventories (positive: gained).
pub(in crate::game::client_side) fn delta(
    before: &BTreeMap<String, i64>, // LOOKUP
    after: &BTreeMap<String, i64>,  // LOOKUP
) -> BTreeMap<String, i64> {
    let mut out = BTreeMap::new(); // LOOKUP
    // ORDER-FREE: the sorted result is a sunrise-ctl JSON diff, not a vanilla order
    for key in before.keys().chain(after.keys()) {
        let d = after.get(key).copied().unwrap_or(0) - before.get(key).copied().unwrap_or(0);
        if d != 0 {
            out.insert(key.clone(), d);
        }
    }
    out
}

pub(in crate::game) enum TaskKind {
    /// Hold keys until a deadline.
    Move {
        keys: Vec<KeyCode>,
        until: Instant,
        from: Vec3,
    },
    Wait {
        until_tick: u64,
    },
    Jump {
        release_tick: u64,
        from_y: f64,
    },
    Goto(Box<Goto>),
    Break(Box<Break>),
    /// A right click on a block or a placement: report after a few ticks.
    Click {
        pos: Option<[i32; 3]>,
        before: Option<BlockStateId>,
        inventory: BTreeMap<String, i64>, // LOOKUP
        report_tick: u64,
        release: Option<Instant>,
        place: bool,
        /// `--sneak`: the click waits until the sneak key has been held.
        sneak: Option<SneakClick>,
    },
    Attack {
        id: Option<u32>,
        health: Option<f32>,
        report_tick: u64,
        /// Where `attack ID`'s click is; `None` for `attack` with no ID.
        aimed: Option<AttackAim>,
    },
}
/// `attack ID`'s click, from the turn to the tick that takes it. Each tick picks before its
/// input (client_pick.rs), so the click queued after one tick's pick is taken with the next
/// tick's pick, which can hold another entity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::game) enum AttackAim {
    /// Turned to the entity at this tick: the reach check waits for the next tick's pick.
    Turned(u64),
    /// Clicked: the command's click waits in the attack click queue behind `ahead` others,
    /// a player's queued before it.
    Clicked { ahead: u32 },
    /// The click was discarded: keybinds were skipped, or an item in use drained it.
    Dropped,
    /// The entity the pick held when the tick's input took the click (and dropped it unless
    /// that is the ID).
    Taken(Option<u32>),
}
impl AttackAim {
    /// KeyMapping.consumeClick took the oldest queued attack click: true when it was the command's.
    pub(in crate::game) fn click_consumed(&mut self) -> bool {
        match self {
            Self::Clicked { ahead } if *ahead > 0 => {
                *ahead -= 1;
                false
            }
            Self::Clicked { .. } => true,
            _ => false,
        }
    }
}
impl TaskKind {
    /// Whether the keys and buttons are released when the task ends. A wait
    /// holds nothing, so what `key w down` pressed stays down through it.
    pub(in crate::game::client_side) fn releases_input(&self) -> bool {
        !matches!(self, TaskKind::Wait { .. })
    }
}
pub(in crate::game) struct Goto {
    pub(in crate::game) target: [f64; 3],
    pub(in crate::game) near: f64,
    pub(in crate::game) sprint: bool,
    pub(in crate::game) path: Plan,
    pub(in crate::game) blocked: Vec<(Node, Node)>,
    pub(in crate::game) progress: Progress,
    pub(in crate::game) next: usize,
    /// Tick of the last waypoint progress, and stuck recoveries so far.
    pub(in crate::game) progress_tick: u64,
    pub(in crate::game) replans: u32,
    pub(in crate::game) jump_until: u64,
    pub(in crate::game) warning: Option<String>,
}
pub(in crate::game) struct Break {
    pub(in crate::game) pos: [i32; 3],
    pub(in crate::game) before: BlockStateId,
    pub(in crate::game) items_before: FxHashSet<u32>, // LOOKUP
    pub(in crate::game) inventory: BTreeMap<String, i64>, // LOOKUP
    pub(in crate::game) started_tick: u64,
    /// Set once the block changed: collect drops until this tick.
    pub(in crate::game) collect_until: Option<u64>,
    pub(in crate::game) broke_tick: u64,
    pub(in crate::game) drops: BTreeMap<u32, ItemStack>, // LOOKUP
}
/// A right click made while sneaking (placing against a crafting table or a
/// chest instead of opening it): the sneak key is held for a couple of ticks
/// first, so the server has the player's shift state before the click.
pub(in crate::game) struct SneakClick {
    /// Not clicked yet: click on this tick.
    pub(in crate::game) click_tick: Option<u64>,
    /// The block (and face) to aim at again, as sneaking lowers the eye.
    pub(in crate::game) aim: Option<([i32; 3], Option<[i32; 3]>)>,
    pub(in crate::game) hold: f64,
}
pub struct Task {
    pub(in crate::game) kind: TaskKind,
    pub(in crate::game) reply: Sender<String>,
    pub deadline: Instant,
    pub name: &'static str,
}

/// Mouse motion an agent feeds over frames (`mouse-move`, `turn --over`,
/// `look-at --over`): eased, through `MouseHandler`'s accumulated movement.
pub(in crate::game) struct Glide {
    /// The whole motion, in mouse units, and how much has been fed.
    pub(in crate::game) total: (f64, f64),
    pub(in crate::game) fed: (f64, f64),
    pub(in crate::game) started: Instant,
    pub(in crate::game) over: Duration,
    /// The pick count (client_pick.rs) at the start: a glide with no motion replies after the
    /// next pick, a tick's or a frame's.
    pub(in crate::game) picks: u64,
    /// The frame count when motion was last fed: the reply waits for the
    /// frame that turns the view with it.
    pub(in crate::game) fed_frame: u64,
    pub(in crate::game) deadline: Instant,
    pub(in crate::game) reply: Sender<String>,
    /// What `look-at` aimed at, reported once the turn is done.
    pub(in crate::game) aim: Option<&'static str>,
}

#[derive(Default)]
pub struct Agent {
    pub task: Option<Task>,
    pub(in crate::game) glide: Option<Glide>,
    /// Control-fixture barrier: hold simulation and packet handling, not transport threads.
    pub hold_server: bool,
}

pub enum Handled {
    Reply(Value),
    /// The reply comes later, from the task.
    Deferred,
    /// Not an agent command.
    No,
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    pub(in crate::game::client_side) fn block_json(
        &self,
        lp: &crate::game::ClientTurn,
        pos: [i32; 3],
    ) -> Value {
        let state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let mut v = json!({
            "pos": pos,
            "block": &*self.res.facts().get(state).name,
            "state": self.state_string(state),
            "loaded": lp.common.lv.world.chunks.contains_key(&(pos[0] >> 4, pos[2] >> 4)),
        });
        // How far a chest's or a shulker box's lid is open, 0..1, as drawn.
        match self.client.be_anims.ticker(state.0) {
            Some(Ticker::Lid) => v["lid"] = json!(self.chest_lid(pos, 1.0)),
            Some(Ticker::Shulker { .. }) => {
                v["lid"] = json!(self.block_anim(lp, pos, 1.0).shulker.0)
            }
            _ => {}
        }
        // The lines of a sign, as this client has them.
        if let Some(sunrise_level::containers::BlockEntity::Sign(sign)) = lp
            .common
            .lv
            .world
            .block_entities
            .get(&(pos[0], pos[1], pos[2]))
        {
            v["sign"] = json!({ "front": sign.front.lines, "back": sign.back.lines });
        }
        // A block a piston moves, as this client animates it: its own
        // PistonMovingBlockEntity, which a block event's moveBlocks made.
        if let Some((_, piston)) = lp
            .common
            .lv
            .world
            .moving_pistons
            .iter()
            .find(|(p, _)| *p == pos)
        {
            v["moving"] = json!({ "progress": piston.progress, "extending": piston.extending });
        }
        v
    }
    pub(in crate::game::client_side) fn stack_value(&self, s: &ItemStack) -> Value {
        let mut v = json!({ "item": &*s.item, "count": s.count });
        if s.damage > 0 {
            v["damage"] = json!(s.damage);
        }
        // How worn a tool or armour piece is: its durability and what is left.
        let items = self.common.res.items();
        if sunrise_sim::stations::is_damageable(items, s) {
            let max = sunrise_sim::stations::max_damage(items, s);
            v["max_damage"] = json!(max);
            v["durability_left"] = json!((i64::from(max) - i64::from(s.damage)).max(0));
        }
        if let Some(c) = sunrise_items::item_data::component_snapshot(s) {
            v["components"] = json!(sunrise_game_data::snbt::to_snbt(&c));
        }
        v
    }
    pub(in crate::game::client_side) fn slot_value(
        &self,
        slot: usize,
        s: &Option<ItemStack>,
    ) -> Value {
        match s {
            Some(s) => {
                let mut v = self.stack_value(s);
                v["slot"] = json!(slot);
                v
            }
            None => json!({ "slot": slot, "item": null }),
        }
    }
    pub(in crate::game::client_side) fn need_world(&self) -> Result<()> {
        if self.client.title.0.is_some() {
            return Err("no world open (title screen); use: open WORLD [SEED] [creative]".into());
        }
        Ok(())
    }
    pub(in crate::game::client_side) fn require_playing_screen(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Result<()> {
        if self.client.title.0.is_some() {
            return Err("no world open (title screen); use: open WORLD [SEED] [creative]".into());
        }
        if lp.common.pl.player.is_none() {
            return Err("the player has not spawned yet; try wait-ready".into());
        }
        if self.client.screen != Screen::Playing
            || self.client.book.is_some()
            || self.client.sign_edit.is_some()
        {
            return Err(format!(
                "the {} screen is open; close it first (close, or click-button)",
                self.screen_label(lp)
            )
            .into());
        }
        Ok(())
    }
    pub(in crate::game::client_side) fn screen_label(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> &'static str {
        if self.dialog_open() {
            return "dialog";
        }
        if self.client.title.0.is_some() {
            return "title";
        }
        if self.client.book.is_some() {
            return "book";
        }
        if self.client.sign_edit.is_some() {
            return "sign";
        }
        match self.client.screen {
            Screen::Playing => "playing",
            Screen::GameModeSwitcher => "gamemode-switcher",
            Screen::Paused => "paused",
            Screen::Options => "options",
            Screen::Inventory if lp.common.pl.station.is_some() => "station",
            Screen::Inventory if lp.common.pl.container.is_some() => "container",
            Screen::Inventory => "inventory",
            Screen::Creative => "creative",
            Screen::Dead => "dead",
            Screen::Chat => "chat",
            Screen::Stats => "stats",
            Screen::Advancements => "advancements",
            Screen::WorldOptions => "world-options",
            Screen::Friends => "friends",
            Screen::Social => "social",
            Screen::ServerLinks => "server-links",
            Screen::ConfirmLink => "confirm-link",
            Screen::DemoIntro => "demo-intro",
            Screen::DialogWarning => "dialog-warning",
            Screen::CommandBlock => "command-block",
            Screen::BlockEditor => "block-editor",
            Screen::Win => "win",
            Screen::DebugOptions => "debug-options",
            Screen::Mod => "mod",
        }
    }
    pub(in crate::game::client_side) fn inventory_counts(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> BTreeMap<String, i64> {
        counts(
            lp.common
                .pl
                .inventory
                .iter()
                .chain(lp.common.pl.armor.iter())
                .chain(std::iter::once(&lp.common.pl.offhand))
                .chain(std::iter::once(&lp.common.pl.carried))
                .flatten()
                .cloned(),
        )
    }

    /// The block or entity under the crosshair.
    pub(in crate::game::client_side) fn looking_at(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Value {
        let Some(eye) = self.common.eye_position(&lp.common) else {
            return Value::Null;
        };
        let block = self.pick(lp).map(|hit| {
            let mut v = self.block_json(lp, hit.pos);
            v["face"] = json!(face_name(hit.face));
            v["point"] = json!(hit.point);
            v["distance"] = json!(dist(eye, hit.point));
            v
        });
        let entity = self.mob_hit(lp).and_then(|(k, d, _)| {
            let m = lp.common.lv.bodies.mobs.get(k)?;
            let base = self.client.replica_store.base(k)?;
            let synced = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, k)?;
            let p = base.position();
            Some(
                json!({ "id": base.id.get(), "type": m.kind.id, "health": synced.health(), "distance": d,
                    "pos": [p.x, p.y, p.z] }),
            )
        });
        let kind = match (&block, &entity) {
            (Some(b), Some(e)) if e["distance"].as_f64() <= b["distance"].as_f64() => "entity",
            (_, Some(_)) if block.is_none() => "entity",
            (Some(_), _) => "block",
            _ => "none",
        };
        json!({ "kind": kind, "block": block, "entity": entity })
    }

    /// The centre of the mob replica with wire id `id`, `None` when there is none.
    fn replica_mob_center(&self, lp: &crate::game::ClientTurn, id: u32) -> Option<[f64; 3]> {
        let key = self
            .client
            .replicas
            .key_by_wire(mod_api::EntityId::new(id)?)?;
        let c = lp
            .common
            .lv
            .bodies
            .mobs
            .get(key)?
            .center(self.client.replica_store.base(key)?);
        Some([c.x, c.y, c.z])
    }

    pub(in crate::game::client_side) fn state_value(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Value {
        let player = lp.common.pl.player.as_ref().map(|p| {
            json!({
                "position": [p.position.x, p.position.y, p.position.z],
                "block_pos": [p.position.x.floor() as i32, p.position.y.floor() as i32, p.position.z.floor() as i32],
                "eye": self.eye_position(&lp.common),
                "yaw": lp.common.pl.yaw,
                "pitch": lp.common.pl.pitch,
                "velocity": [p.velocity.x, p.velocity.y, p.velocity.z],
                "on_ground": p.ground.on_ground,
                "flying": p.flying,
                "fall_flying": p.fall_flying,
                "sneaking": self.held_mapping(Action::Sneak),
                "sprinting": p.sprinting,
                "fov_modifier": self.client.view.fov_modifier,
                "health": p.health.health(),
                "absorption": p.health.absorption(),
                // The hurt animation's ticks left (the camera's hurt tilt).
                "hurt_time": p.health.hurt_animation_time,
                // LivingEntity.deathTime while dead (the camera's death roll).
                "death_time": self.death_time(lp),
                "air": p.air,
                // LocalPlayer.portalEffectIntensity: the Nether portal overlay.
                "portal_effect": self.client.screen_fx.portal,
                "food": p.health.food.food,
                "saturation": p.health.food.saturation,
                "shield_cooldown": self
                    .client.integrated
                    .as_ref()
                    .and_then(|server| {
                        server.ask(|reply| {
                            OwnerRequest::Control(
                                ControlRequest::ShieldCooldown(reply),
                            )
                        })
                    })
                    .and_then(std::result::Result::ok)
                    .unwrap_or(0),
                // ItemCooldowns.getCooldownPercent of the shield: what this window's hotbar draws
                // over it (on a server's client, only what the server's Cooldown packets told it).
                "shield_cooldown_shown": lp.common.pl.cooldowns.percent("minecraft:shield", 0.0),
                "xp": { "level": lp.common.pl.experience.level, "progress": lp.common.pl.experience.progress, "total": lp.common.pl.experience.total },
                "effects": lp.common.pl.potion_effects.list.iter().map(|e| json!({ "id": e.id, "duration_ticks": e.duration, "amplifier": e.amplifier })).collect::<Vec<_>>(),
            })
        });
        let mut state = json!({
                    "dialog": self.dialog_status(),
        "screen": self.screen_label(lp),

        // The sign editor's block and side.
        "sign": self.client.sign_edit.as_ref().map(| s | json!({
        "pos": [s.pos.0,
        s.pos.1,
        s.pos.2],
        "front": s.front }
        )),
                    "menu": self.client.title.0.is_some().then(|| self.title_value()),
                    "world": (self.client.title.0.is_none()).then(|| match &self.client.integrated {
                        Some(server) => server.world_name.clone(),
                        None => self.level.name.clone(),
                    }),
                    "dimension": lp.common.lv.dim().id(),
                    "gamemode": format!("{:?}", lp.common.pl.mode).to_lowercase(),
                    // The bed (its head) the player sleeps in.
                    "sleeping": lp.common.pl.sleeping,
                    // The item in use: its slot and for how many ticks.
                    "using": lp.common.pl.using.map(|(slot, ticks)| json!({ "slot": slot, "ticks": ticks })),
                    // The block being dug: how far along, after how many ticks.
                    "mining": lp.common.pl.mining.as_ref().map(|m| json!({ "pos": m.pos, "progress": m.progress, "ticks": m.ticks })),
                    // The arm swings started (LivingEntity.swing).
                    "swings": lp.common.pl.swings_started,
                    "time": { "day_time": self.common.day_time(&lp.common.lv), "day": self.common.day_time(&lp.common.lv).div_euclid(24000), "time_of_day": self.common.day_time(&lp.common.lv).rem_euclid(24000) },
                    "weather": { "raining": self.level_data.weather.raining, "thundering": self.level_data.weather.thundering },
                    "paused": self.pause,
                    // Mouse movement turns the camera (`apply_mouse_look`): the real
                    // pointer is grabbed, or an agent's `mouse-move` stands in for it.
                    "pointer_grabbed": self.client.captured || self.client.agent_pointer,
                    "player": player,
                    "selected": lp.common.pl.selected + 1,
                    "held": self.held(&lp.common).map(|s| self.stack_value(s)),
                    "looking_at": self.looking_at(lp),
                    "busy": self.client.agent.task.as_ref().map(|t| t.name),
                    "ticks": self.ticks,
                });
        // Who caused the input, and whether a repro recording runs.
        let mut input = self.client.input_trace.0.summary();
        self.client
            .repro
            .0
            .fill_summary(&mut input, self.client.input_trace.0.events());
        state["input"] = input;
        state
    }

    pub fn title_value(&self) -> Value {
        use sunrise_client::title::Mode;
        let Some(title) = &self.client.title.0 else {
            return Value::Null;
        };
        let worlds = || {
            title
                .recent_worlds()
                .iter()
                .map(
                    |w| json!({ "folder": w.folder, "name": w.name, "creative": w.game_mode == 1 }),
                )
                .collect::<Vec<_>>()
        };
        match &title.mode {
            Mode::Main => json!({ "mode": "main", "worlds": worlds() }),
            Mode::Account(_) => json!({ "mode": "account" }),
            Mode::Select {
                worlds: list,
                selected,
            } => json!({
                "mode": "select-world",
                "worlds": list.iter().map(|w| json!({ "folder": w.folder, "name": w.name, "creative": w.game_mode == 1, "corrupted": w.corrupted })).collect::<Vec<_>>(),
                "selected": selected,
            }),
            Mode::Create {
                name,
                seed,
                creative,
                focus,
                options,
            } => json!({
                "mode": "create-world",
                "tab": (["game", "world", "more"][options.tab.min(2)]),
                "fields": { "name": name, "seed": seed },
                "focus": match focus { 0 => "name", 1 => "seed", _ => "none" },
                "creative": creative,
                "hardcore": options.hardcore,
                "difficulty": sunrise_sim::world_options::DIFFICULTIES[options.difficulty()],
                "allow_commands": options.commands(*creative),
                "world_type": options.preset_id(),
                "generate_structures": options.structures,
                "bonus_chest": options.bonus_chest(),
            }),
            Mode::CreateFlat {
                name,
                seed,
                options,
                flat,
                ..
            } => json!({
                "mode": "customize-flat",
                "fields": { "name": name, "seed": seed },
                "superflat": options.world_type == sunrise_sim::save::WorldPreset::Flat,
                "biome": flat.settings().biome,
                "layers": flat.settings().layers.iter().map(|layer| json!({
                    "block": layer.block,
                    "height": layer.height,
                })).collect::<Vec<_>>(),
            }),
            Mode::CreateBuffet { buffet, .. } => json!({
                "mode": "customize-single-biome",
                "biome": buffet.biome(),
                "query": buffet.query(),
            }),
            Mode::CreatePreset { session, .. } => json!({
                "mode": "world-preset-editor", "preset": session.preset,
            }),
            Mode::Edit {
                world,
                name,
                focused,
                adopt_regions,
            } => {
                json!({ "mode": "edit-world", "folder": world.folder, "fields": { "name": name }, "focus": if *focused { "name" } else { "none" }, "adopt_biome_regions": adopt_regions })
            }
            Mode::AdoptBiomeRegions { world, .. } => {
                json!({ "mode": "adopt-biome-regions", "folder": world.folder, "name": world.name })
            }
            Mode::Backup { world, .. } => {
                json!({ "mode": "creating-backup", "folder": world.folder })
            }
            Mode::Delete { world } => {
                json!({ "mode": "delete-world", "folder": world.folder, "name": world.name })
            }
            Mode::BackupBeforeUpgrade { world, .. } => {
                json!({ "mode": "backup-before-upgrade", "folder": world.folder, "name": world.name })
            }
            Mode::OptimizeConfirm {
                world, erase_cache, ..
            } => {
                json!({ "mode": "optimize-world-confirm", "folder": world.folder, "name": world.name, "erase_cache": erase_cache })
            }
            Mode::Optimize { world } => {
                json!({ "mode": "optimize-world", "folder": world.folder, "name": world.name })
            }
            Mode::PackValidationFailed { .. } => json!({ "mode": "pack-validation-failed" }),
            Mode::LowDiskSpace { world } => {
                json!({ "mode": "low-disk-space", "folder": world.folder, "name": world.name })
            }
            Mode::MissingBiomeRegions { world, missing } => {
                json!({ "mode": "missing-biome-regions", "folder": world.folder, "name": world.name, "missing": missing.iter().map(|(owner, region)| json!({ "mod": owner, "region": region })).collect::<Vec<_>>() })
            }
            Mode::MissingMods { world, missing } => {
                json!({ "mode": "missing-mods", "folder": world.folder, "name": world.name, "missing": missing.iter().map(|m| json!({ "mod": m.id, "saved_version": m.saved_version, "code": m.code, "content": m.content, "blocks": m.blocks })).collect::<Vec<_>>() })
            }
            Mode::Recover { world, issues } => {
                let issue = |i: &Option<sunrise_sim::save::DatIssue>| match i {
                    None => json!(null),
                    Some(sunrise_sim::save::DatIssue::Missing) => json!("missing file"),
                    Some(sunrise_sim::save::DatIssue::Unreadable(why)) => json!(why),
                };
                json!({ "mode": "recover-world", "folder": world.folder, "level_dat": issue(&issues[0]), "level_dat_old": issue(&issues[1]) })
            }
            Mode::Recovered { world, success } => {
                json!({ "mode": "recovery-done", "folder": world.folder, "success": success })
            }
            Mode::Error { message, .. } => {
                json!({ "mode": "world-operation-error", "message": message })
            }
            Mode::Multiplayer(sunrise_client::multiplayer::Screen::Disconnected {
                reason, ..
            }) => {
                json!({ "mode": "multiplayer", "disconnected": reason.plain() })
            }
            Mode::Multiplayer(_) => json!({ "mode": "multiplayer" }),
            Mode::Realms(_) => json!({ "mode": "realms" }),
            Mode::MultiplayerWarning { check } => {
                json!({ "mode": "multiplayer-warning", "check": check })
            }
            Mode::Onboarding(_) => json!({ "mode": "accessibility-onboarding" }),
            Mode::BanNotice(_) => json!({ "mode": "ban-notice" }),
        }
    }

    pub(in crate::game::client_side) fn entities_value(
        &self,
        lp: &crate::game::ClientTurn,
        radius: f64,
        kind: Option<&str>,
    ) -> Value {
        let Some(p) = lp.common.pl.player.as_ref() else {
            return json!({ "entities": [] });
        };
        let me = [p.position.x, p.position.y, p.position.z];
        let want = kind.map(namespaced);
        let mut list: Vec<(f64, Value)> = Vec::new();
        let mut push = |pos: [f64; 3], ty: &str, v: Value| {
            let d = dist(me, pos);
            if d <= radius && want.as_deref().is_none_or(|w| w == ty) {
                let mut v = v;
                v["type"] = json!(ty);
                v["pos"] = json!(pos);
                v["distance"] = json!(d);
                list.push((d, v));
            }
        };
        // CAN_BE_PICKED's isPickable (`!isRemoved`): a dead-but-tracked mob
        // — a fake player the server keeps at health 0 — is still here.
        for (k, m) in lp.common.lv.bodies.mobs.iter() {
            let Some(base) = self
                .client
                .replica_store
                .base(k)
                .filter(|b| !b.is_removed())
            else {
                continue;
            };
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, k)
            else {
                continue;
            };
            let mut v = json!({ "id": base.id.get(), "kind": "mob", "health": synced.health(), "baby": m.is_baby(), "hurt_time": m.hurt_time });
            // VillagerData as this game knows it: on a client, what the
            // server's synched data says.
            if matches!(m.species(), Species::Villager | Species::ZombieVillager) {
                v["villager"] = json!({
                    "type": VILLAGER_TYPES[m.extra.variant as usize % VILLAGER_TYPES.len()],
                    "profession": sunrise_sim::mobs::villager::reported_profession(m),
                    "level": m.extra.villager_level,
                });
            }
            let p = base.position();
            push([p.x, p.y, p.z], m.kind.id.as_ref(), v);
        }
        for (k, item) in lp.common.lv.bodies.items.iter() {
            let Some(base) = self.client.replica_store.base(k) else {
                continue;
            };
            let p = base.position();
            push(
                [p.x, p.y, p.z],
                "minecraft:item",
                json!({ "id": base.id.get(), "kind": "item", "item": self.stack_value(&item.stack) }),
            );
        }
        for (k, orb) in lp.common.lv.bodies.orbs.iter() {
            let Some(base) = self.client.replica_store.base(k) else {
                continue;
            };
            let (p, v) = (base.position(), base.velocity);
            push(
                [p.x, p.y, p.z],
                "minecraft:experience_orb",
                json!({ "kind": "orb", "value": orb.value, "velocity": [v.x, v.y, v.z] }),
            );
        }
        list.sort_by(|a, b| a.0.total_cmp(&b.0));
        // What the search covered, so an empty list reads as "none within
        // the radius" rather than "none at all": everything this client
        // tracks, and the loaded chunks.
        json!({
            "entities": list.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
            "radius": radius,
            "type": want,
            "tracked": {
                "mobs": lp.common.lv.bodies.mobs.iter().filter(|(k, _)| self.client.replica_store.base(*k).is_some_and(|b| !b.is_removed())).count(),
                "items": lp.common.lv.bodies.items.len(),
                "orbs": lp.common.lv.bodies.orbs.len(),
            },
            "loaded_chunks": lp.common.lv.world.chunks.len(),
        })
    }

    pub(in crate::game::client_side) fn inventory_value(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Value {
        let armor = ["head", "chest", "legs", "feet"];
        json!({
            "selected": lp.common.pl.selected + 1,
            "held": self.held(&lp.common).map(|s| self.stack_value(s)),
            "hotbar": (0..9).map(|i| self.slot_value(i, &lp.common.pl.inventory[i])).collect::<Vec<_>>(),
            "main": (9..36).map(|i| self.slot_value(i, &lp.common.pl.inventory[i])).collect::<Vec<_>>(),
            "armor": armor.iter().enumerate().map(|(i, name)| {
                let mut v = self.slot_value(500 + i, &lp.common.pl.armor[i]);
                v["part"] = json!(name);
                v
            }).collect::<Vec<_>>(),
            "offhand": self.slot_value(504, &lp.common.pl.offhand),
            "carried": lp.common.pl.carried.as_ref().map(|s| self.stack_value(s)),
            "counts": self.inventory_counts(lp),
        })
    }

    pub(in crate::game::client_side) fn screen_value(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Value {
        let buttons: Vec<Value> = widgets::last()
            .iter()
            .map(|w| json!({ "label": w.label, "enabled": w.enabled, "x": w.x, "y": w.y, "w": w.w, "h": w.h }))
            .collect();
        let mut v = json!({
            "screen": self.screen_label(lp),
            "buttons": buttons,
        });
        if let Some(chat) = &self.client.chat_ui.chat_screen {
            v["chat_input"] = json!(chat.input.value);
            v["chat_suggestions"] = json!(chat.suggestions_visible());
        }
        if self.client.title.0.is_some() {
            v["menu"] = self.title_value();
        }
        if self.client.screen == Screen::Inventory && self.client.title.0.is_none() {
            let mut slots = Vec::new();
            for i in self.slots(lp) {
                let stack = if i == 200 {
                    self.craft_result(lp)
                } else {
                    self.slot_mut(lp, i).clone()
                };
                slots.push(self.slot_value(i, &stack));
            }
            v["slots"] = json!(slots);
            v["carried"] = json!(lp.common.pl.carried.as_ref().map(|s| self.stack_value(s)));
            v["craft_size"] = json!(lp.common.pl.craft_size);
            v["station"] = json!(
                lp.common
                    .pl
                    .station
                    .as_ref()
                    .map(|s| format!("{:?}", s.kind))
            );
            v["container"] = json!(lp.common.pl.container);
            // The title a server gave the menu, span by span as it is drawn.
            if let Some(title) = self.remote_menu_title() {
                let spans = title.spans.iter().map(|s| {
                    json!({
                        "text": s.text,
                        "color": s.style.color.map(|c| format!("#{c:06X}")),
                        "bold": s.style.is_bold(),
                        "italic": s.style.is_italic(),
                    })
                });
                v["title"] = json!(spans.collect::<Vec<_>>());
            }
            // The recipe book's buttons (GUI pixels): the book button, then
            // the recipe buttons of the page, page arrows, filter and tabs.
            let book = self.recipe_book_targets(lp);
            if !book.is_empty() {
                let (open, filtering) = self.recipe_book_flags(lp).unwrap_or_default();
                v["recipe_book"] = json!({
                    "targets": book.iter().map(|t| t.rect).collect::<Vec<_>>(),
                    "known": self.recipe_book_known(),
                    "open": open,
                    "filtering": filtering,
                });
            }
            v["slot_ids"] = json!(
                "0-8 hotbar, 9-35 inventory, 100+ crafting grid (row-major), 200 crafting result, 300+ container, 500-503 armor, 504 offhand, 600+ station"
            );
        }
        v
    }

    pub(in crate::game::client_side) fn messages_value(&self, n: usize) -> Value {
        let titles = &self.client.titles;
        json!({
            "chat": self.remote_chat(n).unwrap_or_else(|| self.client.chat_ui.chat.recent_lines(n)),
            "order": "newest first",
            // The chat lines as drawn: colours, click and hover events.
            "styled": self.client.chat_ui.chat.recent_components(n),
            "title": (titles.time > 0).then(|| titles.title.as_ref().map(|t| t.plain())).flatten(),
            "subtitle": (titles.time > 0).then(|| titles.subtitle.as_ref().map(|t| t.plain())).flatten(),
            "actionbar": (titles.overlay_time > 0).then(|| titles.overlay.as_ref().map(|t| t.plain())).flatten(),
        })
    }

    pub(in crate::game::client_side) fn find_path(
        &self,
        lp: &crate::game::ClientTurn,
        from: Node,
        goal: [f64; 3],
        near: f64,
        blocked: &[(Node, Node)],
    ) -> Option<Plan> {
        navigation::find_path(from, goal, near, blocked, |n| {
            if !lp
                .common
                .lv
                .world
                .chunks
                .contains_key(&(n[0] >> 4, n[2] >> 4))
            {
                return None;
            }
            let f = self
                .common
                .res
                .facts()
                .get(lp.common.lv.world.block(n[0], n[1], n[2]));
            Some(Cell {
                solid: f.full_collision || f.legacy_solid,
                fluid: f.fluid != sunrise_items::blocks::Fluid::None,
                lava: &*f.name == "minecraft:lava",
            })
        })
    }

    /// Point the view at `at` from the eye.
    pub(in crate::game::client_side) fn face_point(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        at: [f64; 3],
    ) -> Result<()> {
        let eye = self.common.eye_position(&lp.common).ok_or("no player")?;
        let (yaw, pitch) = yaw_pitch(eye, at);
        lp.common.pl.yaw = yaw;
        lp.common.pl.pitch = pitch.clamp(-90.0, 90.0);
        Ok(())
    }
    /// Aim at a face of `pos` the crosshair can reach; the face hit.
    pub(in crate::game::client_side) fn aim_block(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: [i32; 3],
        face: Option<[i32; 3]>,
    ) -> Result<[i32; 3]> {
        let eye = self.common.eye_position(&lp.common).ok_or("no player")?;
        let centre = pos.map(|v| f64::from(v) + 0.5);
        let mut faces: Vec<[i32; 3]> = match face {
            Some(f) => vec![f],
            None => FACES.iter().map(|(_, d)| *d).collect(),
        };
        // Faces turned towards the eye first, nearest first.
        faces.sort_by(|a, b| {
            let point = |f: &[i32; 3]| [0, 1, 2].map(|i| centre[i] + f64::from(f[i]) * 0.45);
            dist(eye, point(a)).total_cmp(&dist(eye, point(b)))
        });
        // The first other block a ray stopped at, to name what is in the way.
        let mut in_the_way: Option<[i32; 3]> = None;
        for f in faces {
            for inset in [0.45, 0.3, 0.0] {
                let point = [0, 1, 2].map(|i| centre[i] + f64::from(f[i]) * inset);
                let (yaw, pitch) = yaw_pitch(eye, point);
                let dir = super::view_vector(yaw, pitch);
                let hit = self.clip_ray(lp, eye, dir, self.common.reach(&lp.common));
                if let Some(hit) = &hit
                    && hit.pos == pos
                    && (face.is_none() || hit.face == f)
                {
                    lp.common.pl.yaw = yaw;
                    lp.common.pl.pitch = pitch;
                    return Ok(hit.face);
                }
                if let Some(hit) = hit
                    && hit.pos != pos
                {
                    in_the_way.get_or_insert(hit.pos);
                }
            }
        }
        let d = dist(eye, centre);
        if d > self.common.reach(&lp.common) + 0.9 {
            return Err(format!(
                // java-string: sunrise-ctl reply text, not a vanilla string
                "block {pos:?} is {d:.1} blocks away, out of reach ({:.1}); goto it first",
                self.reach(&lp.common)
            )
            .into());
        }
        if let Some(p) = in_the_way {
            let name = &self
                .common
                .res
                .facts()
                .get(lp.common.lv.world.block(p[0], p[1], p[2]))
                .name;
            return Err(format!(
                "no face of block {pos:?} is visible from here: {name} at {p:?} is in the way"
            )
            .into());
        }
        Err(format!("no face of block {pos:?} is visible from here").into())
    }

    /// `--sneak` on place or interact: hold the sneak key now and click a
    /// couple of ticks later, from the lowered eye (see [`SneakClick`]).
    pub(in crate::game::client_side) fn sneak_click(
        &mut self,
        a: &Args<'_>,
        aim: Option<([i32; 3], Option<[i32; 3]>)>,
        hold: f64,
    ) -> Option<SneakClick> {
        if !a.has("sneak") {
            return None;
        }
        self.press_device_key(KeyCode::ShiftLeft, Source::Agent);
        Some(SneakClick {
            click_tick: Some(self.common.ticks + 2),
            aim,
            hold,
        })
    }

    /// A left or right click, as the mouse would.
    pub fn agent_mouse(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        button: MouseButton,
        pressed: bool,
    ) -> Result<()> {
        self.mouse_mapping(lp, button, pressed, Source::Agent)
    }
    /// Ends the running agent command (and a turn) with `why`, so the agent
    /// hears why rather than the socket just closing (the window closing
    /// while it waits, say).
    pub(in crate::game::client_side) fn agent_cancel(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        why: &str,
    ) {
        let reply = json!({ "error": why, "cancelled": true }).to_string();
        if let Some(t) = self.client.agent.task.take() {
            let _ = t.reply.send(reply.clone());
        }
        if let Some(g) = self.client.agent.glide.take() {
            let _ = g.reply.send(reply);
        }
        self.release_agent_keys(lp);
    }
    pub(in crate::game::client_side) fn release_agent_keys(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        for k in MOVE_KEYS {
            self.release_device_key(&k, Source::Agent);
        }
        if self.mapped_key_down("key.attack") {
            let _ = self.agent_mouse(lp, MouseButton::Left, false);
        }
        if self.mapped_key_down("key.use") {
            let _ = self.agent_mouse(lp, MouseButton::Right, false);
        }
    }

    /// Synthesize the pointer moving to GUI pixel (x, y) and a click there.
    pub(in crate::game::client_side) fn synth_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        x: f32,
        y: f32,
        button: MouseButton,
    ) -> Result<()> {
        self.synth_drag(lp, event_loop, &[(x, y)], button)
    }
    /// The window events of a press at the first GUI point, moves through
    /// the others and a release at the last (one point is a click).
    pub(in crate::game::client_side) fn synth_drag(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        points: &[(f32, f32)],
        button: MouseButton,
    ) -> Result<()> {
        let id = self.client.window.0.as_ref().ok_or("no window yet")?.id();
        let projection = self
            .renderer_pointer_projection()
            .ok_or("no renderer yet")?;
        let device_id = DeviceId::dummy();
        for (i, &point) in points.iter().enumerate() {
            let position = projection.window_pointer(point);
            self.handle_window_event(
                lp,
                event_loop,
                id,
                WindowEvent::CursorMoved {
                    device_id,
                    position,
                },
                super::input_trace::InputOrigin::Agent,
            );
            if i == 0 {
                self.handle_window_event(
                    lp,
                    event_loop,
                    id,
                    WindowEvent::MouseInput {
                        device_id,
                        state: ElementState::Pressed,
                        button,
                    },
                    super::input_trace::InputOrigin::Agent,
                );
            }
        }
        self.handle_window_event(
            lp,
            event_loop,
            id,
            WindowEvent::MouseInput {
                device_id,
                state: ElementState::Released,
                button,
            },
            super::input_trace::InputOrigin::Agent,
        );
        Ok(())
    }

    pub(in crate::game::client_side) fn start_task(
        &mut self,
        name: &'static str,
        kind: TaskKind,
        reply: &Sender<String>,
        timeout: f64,
    ) -> Result<Handled> {
        self.client.agent.task = Some(Task {
            kind,
            reply: reply.clone(),
            deadline: Instant::now() + Duration::from_secs_f64(timeout.clamp(0.05, 3600.0)),
            name,
        });
        Ok(Handled::Deferred)
    }

    /// A deferred agent action (goto, break, wait...) is still running.
    pub(in crate::game::client_side) fn agent_busy(&self) -> bool {
        self.client.agent.task.is_some()
    }

    /// Agent commands; `Handled::No` when `words[0]` is not one of them.
    pub fn agent_command(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        words: &[&str],
        line: &str,
        reply: &Sender<String>,
        event_loop: &dyn EventLoopCtl,
    ) -> Result<Handled> {
        let name = words[0];
        let a = parse_args(&words[1..]);
        let ok = |v: Value| Ok(Handled::Reply(v));
        let blocking = matches!(
            name,
            "move"
                | "jump"
                | "goto"
                | "break"
                | "place"
                | "interact"
                | "use-item"
                | "attack"
                | "wait"
        );
        if blocking && let Some(task) = &self.client.agent.task {
            return Err(format!("busy with {}; wait for it or send stop", task.name).into());
        }
        match name {
            "state" => ok(self.state_value(lp)),
            "looking-at" | "target" => {
                self.need_world()?;
                ok(self.looking_at(lp))
            }
            "entities" => {
                self.need_world()?;
                let radius = a.pos.first().map_or(Ok(32.0), |r| r.parse::<f64>())?;
                ok(self.entities_value(lp, radius, a.pos.get(1).copied()))
            }
            "block" => {
                self.need_world()?;
                ok(self.block_json(lp, a.block_pos(0)?))
            }
            "blocks" => {
                self.need_world()?;
                let (p, q) = (a.block_pos(0)?, a.block_pos(3)?);
                let lo = [0, 1, 2].map(|i| p[i].min(q[i]));
                let hi = [0, 1, 2].map(|i| p[i].max(q[i]));
                let volume: i64 = (0..3).map(|i| i64::from(hi[i] - lo[i] + 1)).product();
                if volume > 32768 {
                    return Err(format!("{volume} blocks; at most 32768 per request").into());
                }
                ok(self.common.blocks_json(&lp.common, lo, hi))
            }
            "light" => {
                self.need_world()?;
                let (p, q) = (a.block_pos(0)?, a.block_pos(3)?);
                let lo = [0, 1, 2].map(|i| p[i].min(q[i]));
                let hi = [0, 1, 2].map(|i| p[i].max(q[i]));
                let volume: i64 = (0..3).map(|i| i64::from(hi[i] - lo[i] + 1)).product();
                if volume > 32768 {
                    return Err(format!("{volume} blocks; at most 32768 per request").into());
                }
                // One hex digit per block, x fastest, then z, then y; `.`
                // outside the loaded chunks.
                let (mut sky, mut block) = (String::new(), String::new());
                for y in lo[1]..=hi[1] {
                    for z in lo[2]..=hi[2] {
                        for x in lo[0]..=hi[0] {
                            let packed = lp
                                .common
                                .lv
                                .world
                                .chunks
                                .get(&(x >> 4, z >> 4))
                                .filter(|_| {
                                    (lp.common.lv.world.bottom_y()..lp.common.lv.world.top_y())
                                        .contains(&y)
                                })
                                .map(|c| c.light(x & 15, y, z & 15));
                            let digit = |v: u8| char::from_digit(u32::from(v), 16).unwrap_or('.');
                            sky.push(packed.map_or('.', |v| digit(v >> 4)));
                            block.push(packed.map_or('.', |v| digit(v & 15)));
                        }
                    }
                }
                ok(json!({ "from": lo, "to": hi, "sky": sky, "block": block }))
            }
            "find-block" => {
                self.need_world()?;
                let want = namespaced(a.get(0, "BLOCK")?);
                let radius = a
                    .pos
                    .get(1)
                    .map_or(Ok(32), |r| r.parse::<i32>())?
                    .clamp(1, 64);
                let eye = self.common.eye_position(&lp.common).ok_or("no player")?;
                let c = eye.map(|v| v.floor() as i32);
                let mut found = Vec::new();
                for y in (c[1] - radius).max(-64)..=(c[1] + radius).min(319) {
                    for z in c[2] - radius..=c[2] + radius {
                        for x in c[0] - radius..=c[0] + radius {
                            let state = lp.common.lv.world.block(x, y, z);
                            if *self.common.res.facts().get(state).name == *want {
                                let d = dist(eye, [x, y, z].map(|v| f64::from(v) + 0.5));
                                found.push((d, [x, y, z]));
                            }
                        }
                    }
                }
                found.sort_by(|a, b| a.0.total_cmp(&b.0));
                let total = found.len();
                ok(json!({
                    "block": want,
                    "count": total,
                    "nearest": found.iter().take(16).map(|(d, p)| json!({ "pos": p, "distance": d })).collect::<Vec<_>>(),
                }))
            }
            "inventory" => {
                self.need_world()?;
                ok(self.inventory_value(lp))
            }
            "screen" => ok(self.screen_value(lp)),
            "messages" => {
                let n = a.pos.first().map_or(Ok(20), |n| n.parse::<usize>())?;
                ok(self.messages_value(n))
            }
            "move" => {
                self.require_playing_screen(lp)?;
                let key = match a.get(0, "DIR")? {
                    "forward" | "w" => KeyCode::KeyW,
                    "back" | "backward" | "s" => KeyCode::KeyS,
                    "left" | "a" => KeyCode::KeyA,
                    "right" | "d" => KeyCode::KeyD,
                    other => {
                        return Err(
                            format!("DIR is forward, back, left or right, not {other}").into()
                        );
                    }
                };
                let seconds = a.f64(1, "SECONDS")?.clamp(0.0, 600.0);
                let mut keys = vec![key];
                if a.has("sprint") {
                    keys.push(KeyCode::ControlLeft);
                }
                if a.has("sneak") {
                    keys.push(KeyCode::ShiftLeft);
                }
                if a.has("jump") {
                    keys.push(KeyCode::Space);
                }
                for &k in &keys {
                    self.press_device_key(k, Source::Agent);
                }
                let from = lp
                    .common
                    .pl
                    .player
                    .as_ref()
                    .map_or(Vec3::ZERO, |p| p.position);
                let until = Instant::now() + Duration::from_secs_f64(seconds);
                self.start_task(
                    "move",
                    TaskKind::Move { keys, until, from },
                    reply,
                    seconds + 5.0,
                )
            }
            "jump" => {
                self.require_playing_screen(lp)?;
                self.press_device_key(KeyCode::Space, Source::Agent);
                let from_y = lp.common.pl.player.as_ref().map_or(0.0, |p| p.position.y);
                let release_tick = self.common.ticks + 3;
                self.start_task(
                    "jump",
                    TaskKind::Jump {
                        release_tick,
                        from_y,
                    },
                    reply,
                    5.0,
                )
            }
            "goto" => {
                self.require_playing_screen(lp)?;
                let target = [a.column(0, "X")?, a.f64(1, "Y")?, a.column(2, "Z")?];
                let near = a.num("near", 0.6)?.max(0.3);
                let timeout = a.num("timeout", 60.0)?;
                let p = lp.common.pl.player.as_ref().ok_or("no player")?.position;
                let from = [
                    p.x.floor() as i32,
                    jmath::round_f64(p.y) as i32,
                    p.z.floor() as i32,
                ];
                let (path, warning) = match self.find_path(lp, from, target, near, &[]) {
                    Some(path) => (path, None),
                    None if a.has("direct") => (
                        Plan {
                            nodes: Vec::new(),
                            complete: true,
                        },
                        Some("no path found through loaded terrain; walking straight".to_owned()),
                    ),
                    None => {
                        return Err(format!(
                            "no walking path to {target:?} through loaded terrain (climbs of more than one block, drops of more than three, lava and unloaded chunks are avoided); pick a nearer or lower spot, raise --near, or use --direct to walk straight at it"
                        )
                        .into());
                    }
                };
                let position = [p.x, p.y, p.z];
                let mut next = 1;
                let aim = path.aim(position, &mut next, target).unwrap_or(target);
                let goto = Goto {
                    target,
                    near,
                    sprint: a.has("sprint"),
                    path,
                    blocked: Vec::new(),
                    progress: Progress::new(position, aim),
                    next,
                    progress_tick: self.common.ticks,
                    replans: 0,
                    jump_until: 0,
                    warning,
                };
                self.start_task("goto", TaskKind::Goto(Box::new(goto)), reply, timeout)
            }
            "mouse-move" => {
                self.turning(lp)?;
                let motion = (a.f64(0, "DX")?, a.f64(1, "DY")?);
                self.start_glide(lp, motion, 0.0, None, reply)
            }
            "turn" if a.has("over") => {
                self.turning(lp)?;
                let (dyaw, dpitch) = (a.f64(0, "DYAW")?, a.f64(1, "DPITCH")?);
                let motion =
                    sunrise_client::mouse::motion_for_turn(dyaw, dpitch, self.look_options(lp));
                self.start_glide(lp, motion, a.num("over", 0.0)?, None, reply)
            }
            "look-at" => {
                self.need_world()?;
                let over = a.has("over").then(|| a.num("over", 0.0)).transpose()?;
                // An entity's target is reported once a frame has picked along the new view.
                if over.is_some() || a.pos.first() == Some(&"entity") {
                    self.turning(lp)?;
                }
                let before = (lp.common.pl.yaw, lp.common.pl.pitch);
                let (aim, value) = match a.pos.first().copied() {
                    Some("block") => {
                        let pos = a.block_pos(1)?;
                        let face = a.pos.get(4).map(|f| face_dir(f)).transpose()?;
                        let hit = self.aim_block(lp, pos, face)?;
                        (
                            "block",
                            json!({ "ok": true, "yaw": lp.common.pl.yaw, "pitch": lp.common.pl.pitch, "face": face_name(hit) }),
                        )
                    }
                    Some("entity") => {
                        let id: u32 = a.get(1, "ID")?.parse()?;
                        let c = self
                            .replica_mob_center(lp, id)
                            .ok_or_else(|| format!("no entity {id}"))?;
                        self.face_point(lp, c)?;
                        // The crosshair target is picked once per tick and per frame
                        // (client_pick.rs): with no motion to feed, the reply waits for the
                        // next pick along the new view, a tick's or a frame's, so a game with
                        // no renderer replies too.
                        if over.is_none() {
                            return self.start_glide(lp, (0.0, 0.0), 0.0, Some("entity"), reply);
                        }
                        // Only the turn below replies.
                        ("entity", Value::Null)
                    }
                    _ => {
                        let at = [a.f64(0, "X")?, a.f64(1, "Y")?, a.f64(2, "Z")?];
                        self.face_point(lp, at)?;
                        (
                            "point",
                            json!({ "ok": true, "yaw": lp.common.pl.yaw, "pitch": lp.common.pl.pitch }),
                        )
                    }
                };
                let Some(over) = over else {
                    return ok(value);
                };
                // Turn there with the mouse instead: the shorter way round.
                let target = (lp.common.pl.yaw, lp.common.pl.pitch);
                (lp.common.pl.yaw, lp.common.pl.pitch) = before;
                let dyaw = f64::from(mth::wrap_degrees_f32(target.0 - before.0));
                let dpitch = f64::from(target.1 - before.1);
                let motion =
                    sunrise_client::mouse::motion_for_turn(dyaw, dpitch, self.look_options(lp));
                self.start_glide(lp, motion, over, Some(aim), reply)
            }
            "attack" => {
                self.require_playing_screen(lp)?;
                let id = a.pos.first().map(|i| i.parse::<u32>()).transpose()?;
                if let Some(id) = id {
                    let c = self
                        .replica_mob_center(lp, id)
                        .ok_or_else(|| format!("no entity {id}"))?;
                    self.face_point(lp, c)?;
                    // The stored pick is still the old view's until the next tick picks.
                    return self.start_task(
                        "attack",
                        TaskKind::Attack {
                            id: Some(id),
                            health: None,
                            report_tick: 0,
                            aimed: Some(AttackAim::Turned(self.common.ticks)),
                        },
                        reply,
                        5.0,
                    );
                }
                let target = self.mob_hit(lp).and_then(|(k, _, _)| {
                    let base = self.client.replica_store.base(k)?;
                    let synced = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, k)?;
                    Some((base.id.get(), synced.health()))
                });
                self.agent_mouse(lp, MouseButton::Left, true)?;
                self.agent_mouse(lp, MouseButton::Left, false)?;
                let report_tick = self.common.ticks + 4;
                self.start_task(
                    "attack",
                    TaskKind::Attack {
                        id: target.map(|t| t.0),
                        health: target.map(|t| t.1),
                        report_tick,
                        aimed: None,
                    },
                    reply,
                    5.0,
                )
            }
            "break" => {
                self.require_playing_screen(lp)?;
                let pos = a.block_pos(0)?;
                let before = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                if self.common.res.facts().is_air(before) {
                    return Err(format!("there is no block at {pos:?}").into());
                }
                self.aim_block(lp, pos, None)?;
                let timeout = a.num("timeout", 30.0)?;
                let task = Break {
                    pos,
                    before,
                    items_before: lp
                        .common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .filter_map(|(k, _)| self.client.replica_store.base(k).map(|b| b.id.get()))
                        .collect(),
                    inventory: self.inventory_counts(lp),
                    started_tick: self.common.ticks,
                    collect_until: None,
                    broke_tick: 0,
                    drops: BTreeMap::new(),
                };
                self.agent_mouse(lp, MouseButton::Left, true)?;
                self.start_task("break", TaskKind::Break(Box::new(task)), reply, timeout)
            }
            "place" => {
                self.require_playing_screen(lp)?;
                let pos = a.block_pos(0)?;
                if let Some(Some(item)) = a.flags.get("item") {
                    self.select_item(lp, &namespaced(item))?;
                }
                let held = self
                    .common
                    .held(&lp.common)
                    .ok_or("nothing in hand to place; select an item")?;
                let held = held.item.clone();
                let before = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
                if !self.common.res.facts().get(before).replaceable
                    && !self.common.res.facts().is_air(before)
                {
                    return Err(format!(
                        "{pos:?} holds {}; break it first",
                        self.res.facts().get(before).name
                    )
                    .into());
                }
                // A replaceable block there (grass, snow) is clicked itself, as
                // a player would; otherwise the face of a neighbour touching it.
                let mut aimed = !self.common.res.facts().is_air(before)
                    && !self.common.res.facts().get(before).outline.is_empty()
                    && self.aim_block(lp, pos, None).is_ok();
                let mut aim_at = aimed.then_some((pos, None));
                for (_, d) in FACES.iter().filter(|_| !aimed) {
                    let d = *d;
                    let support = add(pos, d);
                    let state = lp.common.lv.world.block(support[0], support[1], support[2]);
                    let f = self.common.res.facts().get(state);
                    if self.common.res.facts().is_air(state)
                        || f.replaceable
                        || f.fluid != sunrise_items::blocks::Fluid::None && !f.waterlogged
                    {
                        continue;
                    }
                    let face = d.map(|v| -v);
                    if self.aim_block(lp, support, Some(face)).is_ok() {
                        aimed = true;
                        aim_at = Some((support, Some(face)));
                        break;
                    }
                }
                if !aimed {
                    return Err(format!(
                        "no visible face to place {held} against at {pos:?}; it needs a solid neighbour in reach"
                    )
                    .into());
                }
                let inventory = self.inventory_counts(lp);
                let sneak = self.sneak_click(&a, aim_at, 0.0);
                if sneak.is_none() {
                    self.agent_mouse(lp, MouseButton::Right, true)?;
                    self.agent_mouse(lp, MouseButton::Right, false)?;
                }
                let report_tick = self.common.ticks + 2;
                self.start_task(
                    "place",
                    TaskKind::Click {
                        pos: Some(pos),
                        before: Some(before),
                        inventory,
                        report_tick,
                        release: None,
                        place: true,
                        sneak,
                    },
                    reply,
                    5.0,
                )
            }
            "interact" | "use-item" => {
                self.require_playing_screen(lp)?;
                let hold = a.num("hold", 0.0)?;
                let mut aim_at = None;
                let pos = if name == "interact" {
                    let pos = a.block_pos(0)?;
                    let face = a.pos.get(3).map(|f| face_dir(f)).transpose()?;
                    self.aim_block(lp, pos, face)?;
                    aim_at = Some((pos, face));
                    Some(pos)
                } else {
                    None
                };
                let before = pos.map(|p| lp.common.lv.world.block(p[0], p[1], p[2]));
                let inventory = self.inventory_counts(lp);
                let sneak = self.sneak_click(&a, aim_at, hold);
                let release = if sneak.is_some() {
                    None
                } else {
                    self.agent_mouse(lp, MouseButton::Right, true)?;
                    if hold > 0.0 {
                        Some(Instant::now() + Duration::from_secs_f64(hold))
                    } else {
                        self.agent_mouse(lp, MouseButton::Right, false)?;
                        None
                    }
                };
                let report_tick = self.common.ticks + 2;
                self.start_task(
                    if name == "interact" {
                        "interact"
                    } else {
                        "use-item"
                    },
                    TaskKind::Click {
                        pos,
                        before,
                        inventory,
                        report_tick,
                        release,
                        place: false,
                        sneak,
                    },
                    reply,
                    hold + 5.0,
                )
            }
            "select" => {
                self.need_world()?;
                let what = a.get(0, "SLOT or ITEM")?;
                match what.parse::<usize>() {
                    Ok(n) if (1..=9).contains(&n) => lp.common.pl.selected = n - 1,
                    Ok(_) => return Err("hotbar slots are 1..9".into()),
                    Err(_) => self.select_item(lp, &namespaced(what))?,
                }
                ok(
                    json!({ "ok": true, "selected": lp.common.pl.selected + 1, "held": self.held(&lp.common).map(|s| self.stack_value(s)) }),
                )
            }
            "drop" => {
                self.require_playing_screen(lp)?;
                let all = a.pos.first() == Some(&"all");
                let before = self.common.held(&lp.common).map(|s| self.stack_value(s));
                if self.client.remote.is_some() {
                    // As Q does on a server (and on the single-player server
                    // thread): the server throws the stack, the client predicts it.
                    if !self.common.spectator(&lp.common) {
                        self.remote_drop(lp, all);
                    }
                } else {
                    return Err("not connected to a world".into());
                }
                ok(
                    json!({ "ok": true, "dropped_from": before, "held": self.held(&lp.common).map(|s| self.stack_value(s)) }),
                )
            }
            "open-inventory" => {
                self.require_playing_screen(lp)?;
                self.open_inventory(lp);
                ok(json!({ "ok": true, "screen": self.screen_label(lp) }))
            }
            "click-button" => {
                let label = line
                    // java-string: sunrise-ctl command line, not vanilla text
                    .trim_start()
                    .strip_prefix("click-button")
                    .unwrap_or("")
                    // java-string: sunrise-ctl command line, not vanilla text
                    .trim()
                    .trim_matches('"');
                if label.is_empty() {
                    return Err("click-button LABEL".into());
                }
                let w = widgets::find(&widgets::last(), label)?;
                if !w.enabled {
                    return Err(format!("button {:?} is disabled", w.label).into());
                }
                self.synth_click(
                    lp,
                    event_loop,
                    w.x + w.w / 2.0,
                    w.y + w.h / 2.0,
                    MouseButton::Left,
                )?;
                ok(json!({ "ok": true, "clicked": w.label, "screen": self.screen_label(lp) }))
            }
            "drag-at" => {
                let right = a.pos.first() == Some(&"right");
                let numbers = &a.pos[usize::from(right)..];
                let points = numbers
                    .chunks(2)
                    .map(|c| match c {
                        [x, y] => Ok((x.parse::<f32>()?, y.parse::<f32>()?)),
                        _ => Err("drag-at needs X Y pairs".into()),
                    })
                    .collect::<Result<Vec<_>>>()?;
                if points.is_empty() {
                    return Err("drag-at needs X Y pairs".into());
                }
                let button = if right {
                    MouseButton::Right
                } else {
                    MouseButton::Left
                };
                self.synth_drag(lp, event_loop, &points, button)?;
                ok(json!({ "ok": true, "screen": self.screen_label(lp) }))
            }
            "scroll-at" => {
                let (x, y) = (a.f64(0, "X")? as f32, a.f64(1, "Y")? as f32);
                let steps = a.f64(2, "STEPS")? as f32;
                let id = self.client.window.0.as_ref().ok_or("no window yet")?.id();
                let projection = self
                    .renderer_pointer_projection()
                    .ok_or("no renderer yet")?;
                let device_id = DeviceId::dummy();
                let position = projection.window_pointer((x, y));
                self.handle_window_event(
                    lp,
                    event_loop,
                    id,
                    WindowEvent::CursorMoved {
                        device_id,
                        position,
                    },
                    super::input_trace::InputOrigin::Agent,
                );
                for _ in 0..steps.abs() as u32 {
                    self.handle_window_event(
                        lp,
                        event_loop,
                        id,
                        WindowEvent::MouseWheel {
                            device_id,
                            delta: MouseScrollDelta::LineDelta(0.0, steps.signum()),
                            phase: TouchPhase::Moved,
                        },
                        super::input_trace::InputOrigin::Agent,
                    );
                }
                ok(json!({ "ok": true, "screen": self.screen_label(lp) }))
            }
            "click-at" => {
                let (x, y) = (a.f64(0, "X")? as f32, a.f64(1, "Y")? as f32);
                let button = if a.pos.get(2) == Some(&"right") {
                    MouseButton::Right
                } else {
                    MouseButton::Left
                };
                self.synth_click(lp, event_loop, x, y, button)?;
                ok(json!({ "ok": true, "screen": self.screen_label(lp) }))
            }
            "type" if self.client.title.0.is_some() => {
                // type [--field name|seed] [--replace] TEXT on the title screens.
                let mut text = line
                    // java-string: sunrise-ctl command line, not vanilla text
                    .trim_start()
                    .strip_prefix("type")
                    .unwrap_or("")
                    .strip_prefix(' ')
                    .unwrap_or("");
                let mut field = None;
                let mut replace = false;
                loop {
                    if let Some(rest) = text.strip_prefix("--replace") {
                        replace = true;
                        // java-string: sunrise-ctl command line, not vanilla text
                        text = rest.trim_start();
                    } else if let Some(rest) = text.strip_prefix("--field") {
                        // java-string: sunrise-ctl command line, not vanilla text
                        let rest = rest.trim_start();
                        let (name, rest) = rest.split_once(' ').unwrap_or((rest, ""));
                        field = Some(name.to_owned());
                        text = rest;
                    } else {
                        break;
                    }
                }
                let editing_preset = self.preset_editor_title(lp).is_some();
                let title = self.client.title.0.as_mut().ok_or("no title screen")?;
                if let Some(field) = &field {
                    match &mut title.mode {
                        sunrise_client::title::Mode::Create { focus, options, .. } => {
                            // Each box is on its own tab.
                            *focus = match field.as_str() {
                                "name" => {
                                    options.tab = 0;
                                    0
                                }
                                "seed" => {
                                    options.tab = 1;
                                    1
                                }
                                other => {
                                    return Err(format!(
                                        "the create-world fields are name and seed, not {other}"
                                    )
                                    .into());
                                }
                            }
                        }
                        sunrise_client::title::Mode::Edit { focused, .. } if field == "name" => {
                            *focused = true
                        }
                        _ => {
                            return Err(
                                "--field works on the create-world or edit-world screen".into()
                            );
                        }
                    }
                }
                if editing_preset {
                    if text != "\\b" {
                        self.screen_chars_typed(lp, Some(text));
                    }
                    return ok(json!({ "ok": true, "menu": self.title_value() }));
                }
                if replace {
                    for _ in 0..64 {
                        title.backspace();
                    }
                }
                if text == "\\b" {
                    title.backspace();
                } else {
                    self.screen_text_each(lp, text, |game, _lp, c| game.title_edit(Some(c), false));
                }
                ok(json!({ "ok": true, "menu": self.title_value() }))
            }
            "command" => {
                self.need_world()?;
                let text = line
                    // java-string: sunrise-ctl command line, not vanilla text
                    .trim_start()
                    .strip_prefix("command")
                    .unwrap_or("")
                    // java-string: sunrise-ctl command line, not vanilla text
                    .trim();
                let text = text.strip_prefix('/').unwrap_or(text);
                if text.is_empty() {
                    return Err("command TEXT".into());
                }
                use sunrise_gameplay_common::game::native_server::ClientCommandOutcome;
                let command = format!("/{text}");
                let remote = self.client.integrated.is_none() && self.client.remote.is_some();
                let client = if remote {
                    self.send_signed_chat_input(lp, &command)
                } else {
                    self.run_client_native_command(lp, text)
                };
                if let Some(client) = client {
                    let outcome = match client {
                        ClientCommandOutcome::Failed => None,
                        ClientCommandOutcome::Success(result) => Some((true, result)),
                    };
                    return ok(command_reply(
                        self.client.chat_ui.chat.recent_lines(5),
                        outcome,
                    ));
                }
                // Single player's console is its server thread's.
                if let Some(server) = &self.client.integrated {
                    let (chat, outcome) = server
                        .ask(|reply| {
                            OwnerRequest::Control(ControlRequest::ConsoleCommand { command, reply })
                        })
                        .ok_or(NO_ANSWER)?;
                    return ok(command_reply(chat, outcome));
                }
                // A server we joined answers in the chat, not to this reply:
                // no `success`, no `result`.
                if remote {
                    return ok(json!({ "ok": true }));
                }
                Err("not connected to a world or server".into())
            }
            "pause" => {
                self.require_playing_screen(lp)?;
                self.key_pressed(lp, KeyCode::Escape, KeyCode::Escape)?;
                ok(json!({ "ok": true, "screen": self.screen_label(lp) }))
            }
            "wait" => {
                self.need_world()?;
                let ticks: u64 = a.get(0, "TICKS")?.parse()?;
                let until_tick = self.common.ticks + ticks;
                let timeout = ticks as f64 / 20.0 * 4.0 + 10.0;
                self.start_task("wait", TaskKind::Wait { until_tick }, reply, timeout)
            }
            "stop" => {
                // A cancelled `attack ID` must not leave its queued click to fire later.
                self.finish_agent_attack_input(false);
                let cancelled = self.client.agent.task.take().map(|t| {
                    let _ = t.reply.send(
                        json!({ "error": "cancelled by stop", "cancelled": true }).to_string(),
                    );
                    t.name
                });
                let turning = self.client.agent.glide.take().map(|g| {
                    let _ = g.reply.send(
                        json!({ "error": "cancelled by stop", "cancelled": true }).to_string(),
                    );
                    "turn"
                });
                let cancelled = cancelled.or(turning);
                self.release_agent_keys(lp);
                ok(json!({ "ok": true, "cancelled": cancelled }))
            }
            _ => Ok(Handled::No),
        }
    }

    /// Select the hotbar slot holding `item`.
    pub(in crate::game::client_side) fn select_item(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        item: &str,
    ) -> Result<()> {
        if let Some(i) = (0..9).find(|&i| {
            lp.common.pl.inventory[i]
                .as_ref()
                .is_some_and(|s| &*s.item == item)
        }) {
            lp.common.pl.selected = i;
            return Ok(());
        }
        if lp
            .common
            .pl
            .inventory
            .iter()
            .flatten()
            .any(|s| &*s.item == item)
        {
            return Err(format!(
                "{item} is in the main inventory, not the hotbar; move it with open-inventory and click-slot"
            )
            .into());
        }
        Err(format!("no {item} in the inventory").into())
    }

    /// Mouse motion turns the view only in the world with no screen open
    /// (`MouseHandler` turns the player while the mouse is grabbed).
    pub(in crate::game::client_side) fn turning(&self, lp: &crate::game::ClientTurn) -> Result<()> {
        self.require_playing_screen(lp)?;
        if self.client.agent.glide.is_some() {
            return Err("already turning; wait for it or send stop".into());
        }
        Ok(())
    }

    pub(in crate::game::client_side) fn start_glide(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        total: (f64, f64),
        over: f64,
        aim: Option<&'static str>,
        reply: &Sender<String>,
    ) -> Result<Handled> {
        if !over.is_finite() || !(0.0..=60.0).contains(&over) {
            return Err("--over takes 0 to 60 seconds".into());
        }
        if !(total.0.is_finite() && total.1.is_finite()) {
            return Err("the motion must be finite".into());
        }
        let now = Instant::now();
        let over = Duration::from_secs_f64(over);
        self.client.agent.glide = Some(Glide {
            total,
            fed: (0.0, 0.0),
            started: now,
            over,
            picks: self.client_picks(),
            fed_frame: self.client.frames,
            deadline: now + over + Duration::from_secs(10),
            reply: reply.clone(),
            aim,
        });
        self.advance_glide(lp);
        Ok(Handled::Deferred)
    }

    /// Feed the motion due by now (eased over the glide's time); reply once
    /// all of it has been turned by a frame, or with no motion once a pick
    /// (a tick's or a frame's) has been taken since the start.
    pub(in crate::game::client_side) fn advance_glide(&mut self, lp: &mut crate::game::ClientTurn) {
        let Some(mut g) = self.client.agent.glide.take() else {
            return;
        };
        let done = |_game: &Self, extra: Value, yaw: Value, pitch: Value| {
            let mut v = json!({
                "ok": true,
                "yaw": yaw,
                "pitch": pitch,
                "motion": [g.total.0, g.total.1],
            });
            if let (Value::Object(m), Value::Object(e)) = (&mut v, extra) {
                m.extend(e);
            }
            v
        };
        if let Err(e) = self.require_playing_screen(lp) {
            let _ = g.reply.send(
                json!({ "error": format!("stopped turning: {e}"), "yaw": lp.common.pl.yaw, "pitch": lp.common.pl.pitch })
                    .to_string(),
            );
            return;
        }
        let now = Instant::now();
        let t = if g.over.is_zero() {
            1.0
        } else {
            now.duration_since(g.started).as_secs_f64() / g.over.as_secs_f64()
        };
        let f = sunrise_client::mouse::ease_in_out(t);
        let due = (g.total.0 * f, g.total.1 * f);
        let step = (due.0 - g.fed.0, due.1 - g.fed.1);
        if step != (0.0, 0.0) {
            self.client.mouse.add_motion(step.0, step.1);
            self.client.agent_pointer = true;
            g.fed = due;
            g.fed_frame = self.client.frames;
        }
        let turned = if g.total == (0.0, 0.0) {
            self.client_picks() > g.picks
        } else {
            self.client.frames > g.fed_frame
        };
        if t >= 1.0 && turned {
            let extra = match g.aim {
                Some("block") | Some("entity") => json!({ "target": self.looking_at(lp) }),
                _ => json!({}),
            };
            let _ = g.reply.send(
                done(
                    self,
                    extra,
                    json!(lp.common.pl.yaw),
                    json!(lp.common.pl.pitch),
                )
                .to_string(),
            );
            return;
        }
        if now >= g.deadline {
            let _ = g.reply.send(
                json!({ "error": "no frame was drawn to turn the view", "yaw": lp.common.pl.yaw, "pitch": lp.common.pl.pitch })
                    .to_string(),
            );
            return;
        }
        self.client.agent.glide = Some(g);
    }

    /// The tick's input is taking an attack click (`Minecraft.startAttack`): an `attack ID`
    /// that clicked keeps the entity this tick's pick holds, the pick the click is taken with.
    /// Whether the click is the command's and the pick is not the ID: it is then dropped. The
    /// clicks queued before the command's, and any with no `attack ID` waiting, go on.
    pub(in crate::game) fn agent_attack_click_refused(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> bool {
        let Some(Task {
            kind: TaskKind::Attack {
                aimed: Some(aim), ..
            },
            ..
        }) = self.client.agent.task.as_mut()
        else {
            return false;
        };
        if !aim.click_consumed() {
            return false;
        }
        let picked = self
            .mob_hit(lp)
            .and_then(|(k, _, _)| self.client.replica_store.base(k).map(|b| b.id.get()));
        let Some(Task {
            kind: TaskKind::Attack { id, aimed, .. },
            ..
        }) = self.client.agent.task.as_mut()
        else {
            return false;
        };
        *aimed = Some(AttackAim::Taken(picked));
        picked != *id
    }

    /// An item in use drained an attack click (`handleKeybinds`): the command's click, once its turn comes, is dropped.
    pub(in crate::game) fn agent_attack_click_drained(&mut self) {
        if let Some(Task {
            kind: TaskKind::Attack {
                aimed: Some(aim), ..
            },
            ..
        }) = self.client.agent.task.as_mut()
            && aim.click_consumed()
        {
            *aim = AttackAim::Dropped;
        }
    }

    /// Resolve a queued `attack ID` click that keybinds didn't take or whose task is ending.
    /// The drain hook records a drained click; if keybinds ran and the command still waits
    /// with no click queued, the click vanished without being consumed.
    pub(in crate::game) fn finish_agent_attack_input(&mut self, keybinds_ran: bool) {
        if keybinds_ran && self.remote_attack_clicks_queued() != 0 {
            return;
        }
        if let Some(Task {
            kind: TaskKind::Attack { aimed, .. },
            ..
        }) = self.client.agent.task.as_mut()
            && matches!(aimed, Some(AttackAim::Clicked { .. }))
        {
            *aimed = Some(AttackAim::Dropped);
            if !keybinds_ran {
                // ToggleKeyMapping.release keeps pending clicks. Retire just the command's
                // click, not the player's, before it can act without its target check.
                self.consume_mapping_click("key.attack");
            }
        }
    }

    /// Advance the running agent task; reply when it ends.
    pub fn advance_agent(&mut self, lp: &mut crate::game::ClientTurn) {
        self.advance_glide(lp);
        let timed_out = self
            .client
            .agent
            .task
            .as_ref()
            .is_some_and(|task| Instant::now() >= task.deadline);
        if timed_out {
            self.finish_agent_attack_input(false);
        }
        let Some(mut task) = self.client.agent.task.take() else {
            return;
        };
        let result = self.step_task(lp, &mut task.kind, timed_out);
        match result {
            Some(value) => {
                if task.kind.releases_input() {
                    self.release_agent_keys(lp);
                }
                let _ = task.reply.send(value.to_string());
            }
            None => self.client.agent.task = Some(task),
        }
    }

    pub(in crate::game::client_side) fn position(&self, lp: &crate::game::ClientTurn) -> [f64; 3] {
        lp.common
            .pl
            .player
            .as_ref()
            .map_or([0.0; 3], |p| [p.position.x, p.position.y, p.position.z])
    }

    /// One frame of a task: Some(reply) when it is over.
    pub(in crate::game::client_side) fn step_task(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        kind: &mut TaskKind,
        timed_out: bool,
    ) -> Option<Value> {
        // Leaving the world (death, a screen, the title) ends movement tasks.
        let interrupted = if self.client.title.0.is_some() || lp.common.pl.player.is_none() {
            Some("the world closed")
        } else if self.client.screen == Screen::Dead {
            Some("the player died")
        } else {
            None
        };
        match kind {
            TaskKind::Move { keys, until, from } => {
                if let Some(why) = interrupted {
                    return Some(json!({ "error": why, "position": self.position(lp) }));
                }
                for &k in keys.iter() {
                    self.press_device_key(k, Source::Agent);
                }
                if Instant::now() < *until && !timed_out {
                    return None;
                }
                let to = self.position(lp);
                Some(
                    json!({ "ok": true, "from": [from.x, from.y, from.z], "position": to,
                             "moved": dist([from.x, from.y, from.z], to) }),
                )
            }
            TaskKind::Wait { until_tick } => {
                if self.common.ticks >= *until_tick {
                    Some(json!({ "ok": true, "ticks": self.ticks }))
                } else if timed_out {
                    Some(
                        json!({ "error": "game ticks are not advancing (paused?)", "ticks": self.ticks }),
                    )
                } else {
                    None
                }
            }
            TaskKind::Jump {
                release_tick,
                from_y,
            } => {
                if self.common.ticks >= *release_tick || timed_out {
                    self.release_device_key(&KeyCode::Space, Source::Agent);
                    let on_ground = lp
                        .common
                        .pl
                        .player
                        .as_ref()
                        .is_some_and(|p| p.ground.on_ground);
                    if on_ground || timed_out {
                        return Some(
                            json!({ "ok": true, "from_y": from_y, "position": self.position(lp) }),
                        );
                    }
                }
                None
            }
            TaskKind::Goto(goto) => {
                if let Some(why) = interrupted {
                    return Some(json!({ "error": why, "position": self.position(lp) }));
                }
                if self.client.screen != Screen::Playing {
                    return Some(
                        json!({ "error": format!("the {} screen opened", self.screen_label(lp)), "position": self.position(lp) }),
                    );
                }
                self.step_goto(lp, goto, timed_out)
            }
            TaskKind::Break(b) => self.step_break(lp, b, timed_out, interrupted),
            TaskKind::Click {
                pos,
                before,
                inventory,
                report_tick,
                release,
                place,
                sneak,
            } => {
                if let Some(s) = sneak
                    && let Some(at) = s.click_tick
                {
                    if self.common.ticks < at && !timed_out && interrupted.is_none() {
                        return None;
                    }
                    s.click_tick = None;
                    if interrupted.is_none() && !timed_out {
                        if let Some((p, f)) = s.aim {
                            let _ = self.aim_block(lp, p, f);
                        }
                        let _ = self.agent_mouse(lp, MouseButton::Right, true);
                        if s.hold > 0.0 {
                            *release = Some(Instant::now() + Duration::from_secs_f64(s.hold));
                        } else {
                            let _ = self.agent_mouse(lp, MouseButton::Right, false);
                        }
                        *report_tick = self.common.ticks + 2;
                        return None;
                    }
                }
                if let Some(at) = release {
                    if Instant::now() < *at && !timed_out && interrupted.is_none() {
                        return None;
                    }
                    let _ = self.agent_mouse(lp, MouseButton::Right, false);
                    *release = None;
                    *report_tick = self.common.ticks + 2;
                }
                if self.common.ticks < *report_tick && !timed_out {
                    return None;
                }
                let changed = match (*pos, *before) {
                    (Some(p), Some(b)) => lp.common.lv.world.block(p[0], p[1], p[2]) != b,
                    _ => false,
                };
                // A client of a server (single player's server thread, a LAN
                // guest) sees the block once the server's answer comes.
                if *place
                    && !changed
                    && self.client.remote.is_some()
                    && self.common.ticks < *report_tick + 20
                    && !timed_out
                {
                    return None;
                }
                // Likewise a block's menu (crafting table, furnace, chest)
                // opens once the server's open-screen packet comes: wait for
                // it while nothing else came of the click yet.
                if !*place
                    && pos.is_some()
                    && !changed
                    && self.client.remote.is_some()
                    && self.client.screen == Screen::Playing
                    && *inventory == self.inventory_counts(lp)
                    && self.common.ticks < *report_tick + 20
                    && !timed_out
                {
                    return None;
                }
                if sneak.is_some() {
                    self.release_device_key(&KeyCode::ShiftLeft, Source::Agent);
                }
                let after = pos.map(|p| self.block_json(lp, p));
                let used = delta(inventory, &self.inventory_counts(lp));
                let mut v = json!({
                    "ok": !*place || changed,
                    "block_before": before.map(|b| self.state_string(b)),
                    "block": after,
                    "changed": changed,
                    "inventory_change": used,
                    "screen": self.screen_label(lp),
                });
                if *place && !changed {
                    // The player's own box (0.6 wide, 1.8 high) in the cell
                    // is the usual reason: say so.
                    let p = self.position(lp);
                    let player_inside = pos.is_some_and(|b| {
                        (0..3).all(|i| {
                            let (lo, hi) = if i == 1 {
                                (p[1], p[1] + 1.8)
                            } else {
                                (p[i] - 0.3, p[i] + 0.3)
                            };
                            lo < f64::from(b[i]) + 1.0 && hi > f64::from(b[i])
                        })
                    });
                    v["error"] = json!(if player_inside {
                        "the block did not change: the player is standing in that cell; move out of it first"
                    } else {
                        "the block did not change (blocked by an entity, or the item cannot be placed)"
                    });
                }
                Some(v)
            }
            TaskKind::Attack {
                id,
                health,
                report_tick,
                aimed,
            } => {
                if let Some(AttackAim::Turned(at)) = *aimed {
                    if self.common.ticks <= at && !timed_out && interrupted.is_none() {
                        return None;
                    }
                    if let Some(why) = interrupted {
                        return Some(json!({ "error": why }));
                    }
                    if timed_out {
                        return Some(json!({ "error": "game ticks are not advancing (paused?)" }));
                    }
                    let ahead = self.remote_attack_clicks_queued();
                    *aimed = Some(AttackAim::Clicked { ahead });
                    let target = self.mob_hit(lp).and_then(|(k, _, _)| {
                        let base = self.client.replica_store.base(k)?;
                        let synced =
                            sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, k)?;
                        Some((base.id.get(), synced.health()))
                    });
                    if target.map(|t| t.0) != *id {
                        return Some(
                            json!({ "error": "that entity is out of reach or hidden; get closer" }),
                        );
                    }
                    *health = target.map(|t| t.1);
                    if let Err(e) = self
                        .require_playing_screen(lp)
                        .and_then(|()| self.agent_mouse(lp, MouseButton::Left, true))
                        .and_then(|()| self.agent_mouse(lp, MouseButton::Left, false))
                    {
                        return Some(json!({ "error": e.to_string() }));
                    }
                    if self.remote_attack_clicks_queued() == ahead {
                        return Some(json!({ "error": "the attack click queue is full" }));
                    }
                    *report_tick = self.common.ticks + 4;
                    return None;
                }
                // The check above read an earlier pick: the one the click was taken with
                // decides, and on another target the click was dropped.
                if let Some(AttackAim::Taken(picked)) = *aimed
                    && picked != *id
                {
                    return Some(json!({
                        "error": "another target was under the crosshair when the click was taken; nothing was clicked",
                        "picked": picked,
                    }));
                }
                if self.common.ticks < *report_tick && !timed_out {
                    return None;
                }
                if matches!(*aimed, Some(AttackAim::Clicked { .. } | AttackAim::Dropped)) {
                    return Some(json!({ "error": "the attack click was not taken" }));
                }
                let now = id.and_then(|id| {
                    let key = self
                        .client
                        .replicas
                        .key_by_wire(mod_api::EntityId::new(id)?)?;
                    sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)
                });
                Some(json!({
                    "ok": true,
                    "target": id,
                    "health_before": health,
                    "health": now.map(|s| s.health()),
                    "alive": now.is_some_and(|s| s.alive()),
                    "hit": id.is_some(),
                }))
            }
        }
    }

    pub(in crate::game::client_side) fn step_goto(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        g: &mut Goto,
        timed_out: bool,
    ) -> Option<Value> {
        let p = self.position(lp);
        let on_ground = lp
            .common
            .pl
            .player
            .as_ref()
            .is_some_and(|p| p.ground.on_ground);
        let horizontal =
            |a: [f64; 3], b: [f64; 3]| ((a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
        if navigation::arrived(p, g.target, g.near) {
            return Some(
                json!({ "ok": true, "arrived": true, "position": p, "target": g.target,
                                "distance": dist(p, g.target), "horizontal_distance": horizontal(p, g.target), "warning": g.warning }),
            );
        }
        if timed_out {
            return Some(
                json!({ "error": "timed out before arriving", "arrived": false, "position": p,
                                "target": g.target, "distance": dist(p, g.target), "horizontal_distance": horizontal(p, g.target), "warning": g.warning }),
            );
        }
        let previous_next = g.next;
        let mut aim = g.path.aim(p, &mut g.next, g.target);
        if let Some(aim) = aim {
            if g.next != previous_next {
                g.progress = Progress::new(p, aim);
                g.progress_tick = self.common.ticks;
            } else if g.progress.advance(p, aim) {
                g.progress_tick = self.common.ticks;
            }
        }
        let stalled = self.common.ticks.saturating_sub(g.progress_tick);
        if stalled > 60 && on_ground {
            g.jump_until = self.common.ticks + 4;
        }
        if aim.is_none() || stalled > 120 {
            if stalled > 120 {
                g.replans += 1;
                if g.replans > 3 {
                    return Some(
                        json!({ "error": "stuck: cannot make progress", "arrived": false,
                        "position": p, "target": g.target, "distance": dist(p, g.target), "horizontal_distance": horizontal(p, g.target) }),
                    );
                }
                if g.next > 0 && g.next < g.path.nodes.len() {
                    let edge = (g.path.nodes[g.next - 1], g.path.nodes[g.next]);
                    if edge.0 != edge.1 && !g.blocked.contains(&edge) {
                        g.blocked.push(edge);
                    }
                }
            }
            let from = [
                p[0].floor() as i32,
                jmath::round_f64(p[1]) as i32,
                p[2].floor() as i32,
            ];
            let Some(path) = self.find_path(lp, from, g.target, g.near, &g.blocked) else {
                return Some(
                    json!({ "error": "no further walking progress through loaded terrain",
                    "arrived": false, "position": p, "target": g.target,
                    "distance": dist(p, g.target), "horizontal_distance": horizontal(p, g.target), "warning": g.warning }),
                );
            };
            g.path = path;
            g.next = 1;
            g.progress_tick = self.common.ticks;
            aim = g.path.aim(p, &mut g.next, g.target);
            g.progress = Progress::new(p, aim.unwrap_or(g.target));
        }
        let Some(aim) = aim else {
            return Some(
                json!({ "error": "path did not provide a new walking waypoint",
                "arrived": false, "position": p, "target": g.target }),
            );
        };
        let d = [aim[0] - p[0], aim[2] - p[2]];
        if d[0].abs() + d[1].abs() > 1e-3 {
            lp.common.pl.yaw = (mth::atan2(-d[0], d[1]) * f64::from(mth::RAD_TO_DEG)) as f32;
        }
        self.press_device_key(KeyCode::KeyW, Source::Agent);
        if g.sprint {
            self.press_device_key(KeyCode::ControlLeft, Source::Agent);
        }
        // Step up onto the next block, or out of water.
        let in_water = {
            let b = p.map(|v| v.floor() as i32);
            self.common
                .res
                .facts()
                .get(lp.common.lv.world.block(b[0], b[1], b[2]))
                .fluid
                != sunrise_items::blocks::Fluid::None
        };
        if aim[1] > p[1] + 0.5 && horizontal(p, aim) < 1.6 && on_ground {
            g.jump_until = self.common.ticks + 4;
        }
        if self.common.ticks < g.jump_until || in_water {
            self.press_device_key(KeyCode::Space, Source::Agent);
        } else {
            self.release_device_key(&KeyCode::Space, Source::Agent);
        }
        None
    }

    /// Whether a mined block is gone: air, or the bare fluid a waterlogged
    /// block or ice leaves behind.
    pub(in crate::game::client_side) fn block_gone(&self, state: BlockStateId) -> bool {
        let facts = self.common.res.facts();
        let f = facts.get(state);
        facts.is_air(state) || f.fluid != sunrise_items::blocks::Fluid::None && !f.waterlogged
    }

    pub(in crate::game::client_side) fn step_break(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        b: &mut Break,
        timed_out: bool,
        interrupted: Option<&str>,
    ) -> Option<Value> {
        let state = lp.common.lv.world.block(b.pos[0], b.pos[1], b.pos[2]);
        if b.collect_until.is_none() {
            if let Some(why) = interrupted {
                return Some(json!({ "error": why, "pos": b.pos }));
            }
            if state != b.before && !self.block_gone(state) {
                // Changed into another block while mined (dirt spread to
                // grass, a crop grew, copper weathered): keep mining it.
                b.before = state;
            }
            if state != b.before {
                // Broken: collect what drops for a moment.
                let _ = self.agent_mouse(lp, MouseButton::Left, false);
                b.broke_tick = self.common.ticks;
                b.collect_until = Some(self.common.ticks + 20);
            } else if timed_out {
                let _ = self.agent_mouse(lp, MouseButton::Left, false);
                // The held item explains most slow breaks: a tool that broke
                // mid-vein leaves the bare hand, and stone never breaks by hand.
                return Some(json!({
                    "error": "timed out before the block broke", "pos": b.pos,
                    "block": self.state_string(state), "ticks": self.ticks - b.started_tick,
                    "held": self.held(&lp.common).map(|s| self.stack_value(s)),
                }));
            } else if self.client.screen != Screen::Playing {
                return Some(
                    json!({ "error": format!("the {} screen opened", self.screen_label(lp)), "pos": b.pos }),
                );
            } else {
                // Keep the crosshair on the block (the player may drift).
                if self.pick(lp).is_none_or(|h| h.pos != b.pos)
                    && let Err(e) = self.aim_block(lp, b.pos, None)
                {
                    let _ = self.agent_mouse(lp, MouseButton::Left, false);
                    return Some(json!({ "error": e.to_string(), "pos": b.pos }));
                }
                if !self.mapped_key_down("key.attack") {
                    let _ = self.agent_mouse(lp, MouseButton::Left, true);
                }
                return None;
            }
        }
        // New item entities near the block are its drops.
        let centre = b.pos.map(|v| f64::from(v) + 0.5);
        for (k, item) in lp.common.lv.bodies.items.iter() {
            let Some(base) = self.client.replica_store.base(k) else {
                continue;
            };
            let (id, p) = (base.id.get(), base.position());
            if !b.items_before.contains(&id) && dist(centre, [p.x, p.y, p.z]) < 3.0 {
                b.drops.insert(id, item.stack.clone());
            }
        }
        let remaining = b
            .drops
            .keys()
            .filter(|id| {
                lp.common.lv.bodies.items.iter().any(|(k, _)| {
                    self.client
                        .replica_store
                        .base(k)
                        .is_some_and(|base| base.id.get() == **id)
                })
            })
            .count();
        let until = b.collect_until.unwrap_or(0);
        if (self.common.ticks < until && (remaining > 0 || self.common.ticks < b.broke_tick + 3))
            && !timed_out
        {
            return None;
        }
        Some(json!({
            "ok": true,
            "pos": b.pos,
            "block_before": self.state_string(b.before),
            "block": self.state_string(state),
            "ticks": b.broke_tick - b.started_tick,
            // ORDER-FREE: counts() folds the stacks into a sorted sunrise-ctl JSON map
            "drops": counts(b.drops.values().cloned()),
            "picked_up": delta(&b.inventory, &self.inventory_counts(lp)),
            "held": self.held(&lp.common).map(|s| self.stack_value(s)),
            "items_left_on_ground": remaining,
            "on_ground": lp.common.lv.bodies.items.iter().filter_map(|(k, i)| {
                let base = self.client.replica_store.base(k)?;
                let id = base.id.get();
                if !b.drops.contains_key(&id) {
                    return None;
                }
                let p = base.position();
                Some(json!({
                    "id": id, "item": &*i.stack.item, "count": i.stack.count,
                    "pos": [p.x, p.y, p.z],
                }))
            }).collect::<Vec<_>>(),
        }))
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod tests {
    use super::*;

    #[test]
    fn whole_goto_coordinates_name_a_block() {
        assert!(whole("8") && whole("-12"));
        assert!(!whole("8.0") && !whole("8.25") && !whole("1e2"));
    }

    #[test]
    fn only_wait_keeps_held_input() {
        assert!(!TaskKind::Wait { until_tick: 40 }.releases_input());
        let jump = TaskKind::Jump {
            release_tick: 4,
            from_y: 64.0,
        };
        assert!(jump.releases_input());
    }

    #[test]
    fn parses_flags_and_values() {
        let a = parse_args(&["1", "2", "--near", "3", "--sprint", "--timeout=9", "-4"]);
        assert_eq!(a.pos, ["1", "2", "-4"]);
        assert_eq!(a.flags["near"], Some("3"));
        assert_eq!(a.flags["sprint"], None);
        assert_eq!(a.flags["timeout"], Some("9"));
        assert_eq!(a.num("near", 0.0).unwrap(), 3.0);
        assert_eq!(a.num("missing", 7.0).unwrap(), 7.0);
        assert!(a.f64(5, "X").is_err());
        assert_eq!(a.block_pos(0).ok(), Some([1, 2, -4]));
        assert!(a.block_pos(1).is_err());
        assert_eq!(
            parse_args(&["-1", "64", "2"]).block_pos(0).unwrap(),
            [-1, 64, 2]
        );
    }

    #[test]
    fn yaw_and_pitch_follow_minecraft() {
        let (yaw, pitch) = yaw_pitch([0.0; 3], [0.0, 0.0, 1.0]);
        assert!(yaw.abs() < 1e-4 && pitch.abs() < 1e-4);
        let (yaw, _) = yaw_pitch([0.0; 3], [-1.0, 0.0, 0.0]);
        assert!((yaw - 90.0).abs() < 1e-4);
        let (_, pitch) = yaw_pitch([0.0; 3], [0.0, -1.0, 0.0]);
        assert!((pitch - 90.0).abs() < 1e-4);
    }

    #[test]
    fn faces_round_trip() {
        for (name, dir) in FACES {
            assert_eq!(face_dir(name).unwrap(), dir);
            assert_eq!(face_name(dir), name);
        }
        assert!(face_dir("sideways").is_err());
    }

    #[test]
    fn command_reply_carries_the_commands_own_outcome() {
        let chat = || vec!["Gave 4 Oak Log".to_owned()];
        // `/give @s oak_log 4` returns the number of targets, 1.
        assert_eq!(
            command_reply(chat(), Some((true, 1))),
            json!({"ok": true, "chat": ["Gave 4 Oak Log"], "success": true, "result": 1})
        );
        // `/clear` of nothing: the command ran and failed, with result 0.
        assert_eq!(
            command_reply(vec![], Some((false, 0))),
            json!({"ok": true, "chat": [], "success": false, "result": 0})
        );
        // Never reached its callback: delivered, not successful, no result.
        assert_eq!(
            command_reply(vec![], None),
            json!({"ok": true, "chat": [], "success": false, "result": null})
        );
    }

    #[test]
    fn inventory_delta() {
        let before = BTreeMap::from([("a".to_owned(), 2), ("b".to_owned(), 1)]);
        let after = BTreeMap::from([("a".to_owned(), 5), ("c".to_owned(), 1)]);
        let d = delta(&before, &after);
        assert_eq!(
            d,
            BTreeMap::from([
                ("a".to_owned(), 3),
                ("b".to_owned(), -1),
                ("c".to_owned(), 1)
            ])
        );
    }
}

#[cfg(test)]
mod attack_aim_tests {
    use super::AttackAim;

    #[test]
    fn click_consumed_counts_down_the_clicks_ahead_then_claims_its_own() {
        let mut a = AttackAim::Clicked { ahead: 2 };
        assert!(!a.click_consumed());
        assert_eq!(a, AttackAim::Clicked { ahead: 1 });
        assert!(!a.click_consumed());
        assert_eq!(a, AttackAim::Clicked { ahead: 0 });
        assert!(a.click_consumed());

        for mut aim in [
            AttackAim::Dropped,
            AttackAim::Taken(Some(5)),
            AttackAim::Turned(3),
        ] {
            let before = aim;
            assert!(!aim.click_consumed());
            assert_eq!(aim, before);
        }
    }
}
