//! `sunrise-bots`: load-test bots for any Minecraft Java Edition 26.3 server, vanilla, Paper or Sunrise
//! (docs/server.md, section 9). Each bot logs in offline, goes through configuration as vanilla's client
//! does, answers keep-alives and pings, accepts teleports, acknowledges chunk batches, and moves at 20 Hz.
//!
//! Bots fly a little above the ground, so the server must give them creative mode (`gamemode=creative`
//! and `force-gamemode=true`): they never touch blocks, so they need no world of their own, and no server
//! can refuse their moves for walking into terrain. Every behaviour is deterministic from `--seed`.
//!
//! `--behaviour fight` is the exception: the bots play in survival (`gamemode=survival`, `force-gamemode=true`,
//! and `allow-flight=true` because they hold their spawn height instead of standing on terrain they cannot
//! see). They track the entities the server sends, walk to the nearest living one and attack it at vanilla's
//! bare-hand cooldown (every 5 ticks). With `--pvp true` (the default) the other bots are targets too, which
//! hurts only when the server has `pvp=true`.
//!
//!   sunrise-bots --server 127.0.0.1:25565 --bots 25 --behaviour mixed --seconds 360 --report bots.json
//!
//! It prints one JSON line a second (bots online, chunks received), one with the first bot's spawn position, and
//! writes a summary with `--report`.
//! A bot moves only while it holds the chunk it stands in: vanilla's client stops ticking its player in a chunk
//! it hasn't received, so a player can't outrun the server's chunk sending, on any server.
//! Each bot also keeps the chunks it holds, as a client's chunk cache does, so the report tells chunks that
//! entered the view apart from chunks sent again while the bot still held them (`resent`), and counts the
//! times the server pulled a bot back (`pulled_back`: a teleport after the first, as for "moved too quickly").

//! The report also has wire bytes in and out (`bytes_in`, `bytes_out`, per bot and in total, after
//! compression) and join-time percentiles (`join_time`: p50, p99 and max in milliseconds).

mod cohort;

use cohort::{BotTrace, BoundaryKind, Cohort, DrainOutcome, FenceStep, GametimeAction, chunk_of};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        Arc, LazyLock, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use sunrise_core::vanilla_bytes::Writer;
use sunrise_protocol::{
    PROTOCOL_VERSION,
    buf::Reader,
    connection::{ConnWriter, Connection, Counters},
    crypto::offline_uuid,
    entity_data, ids,
    item::Stack,
    packets::{
        Empty, configuration,
        handshake::{self, Intention},
        login::{self, ServerHello},
        play, recipes,
    },
};

const HELP: &str = "\
sunrise-bots: load-test bots for a Minecraft Java Edition 26.3 server (offline mode, creative)

  --server HOST:PORT     default 127.0.0.1:25565
  --bots N               default 10
  --behaviour B          idle, hotbar, walk, explore, fight, random or mixed (60 % walk, 20 % explore, 20 % idle); default mixed.
                         random: every 4 to 16 s each bot picks one of wandering, flying off in a new direction, standing,
                         switching hotbar slots, attacking the nearest mob, or attempting to place stone around itself.
                         fight needs gamemode=survival, force-gamemode=true and allow-flight=true.
                         stand: stays on the ground where the server puts it (/tp), for a survival test.
                         One abusive client, to test a server's limits (run it beside a normal crowd):
                         flood-move (--flood moves a tick, each 64 to 256 blocks away, ignoring chunks),
                         flood-acks (--flood chunk batch acks asking for 64 chunks a tick, while exploring),
                         flood-packets (--flood rotations a tick),
                         flood-chunks (one move a tick, 9.9 blocks straight ahead: as fast as the
                         moved-too-quickly check allows, never waiting for chunks),
                         and --flood a tick of packets that cost the server work:
                         flood-use (place and break stone around itself), flood-click (inventory
                         clicks with a stale state), flood-suggest (command suggestions, every
                         other one 30 000 characters long), flood-book (100 pages of 1024 characters
                         into a writable book), flood-sign (four 384-character lines on the block
                         below), flood-recipe (recipe book placements)
  --ack-mode MODE        chunk batch feedback: vanilla (default) or 64 (fixed chunks per tick);
                         one ACK per completed batch; use explore for a controlled pacing test
  --hold-acks PATH       while PATH exists, the batch ACKs wait (the server's quota then keeps chunks
                         pending); once it is gone, the next packet sends them
  --flood N              packets a tick for the flood behaviours; default 100
  --attack NAME          attack the player NAME twice a second, from wherever the bot is (a reach test),
                         swinging after each attack as vanilla's client does. NAME,NAME...: each of them
                         in the same tick (a multi-target kill aura, to test an anticheat);
                         the report gives each bot's last health. A UUID instead of a NAME: the
                         entity with that UUID (a boat summoned with it, say)
  --attack-after S       start attacking S seconds after joining; default 5
  --attack-rounds N      stop after N rounds of attacks (each hits every target seen so far once);
                         default no limit
  --no-swing             attack without swinging (a kill aura hiding its swing, to test an anticheat)
  --no-loaded            never say the level is loaded (ServerboundPlayerLoadedPacket): a vanilla server
                         ignores the player's moves and actions for its first 3 seconds
  --scene-ticks          stand and acknowledge chunks at a fixed rate under server barriers
  --no-read              stop reading from the server once spawned (a client that lets the
                         server's replies pile up)
  --join-every SECONDS   default 1
  --controlled           read commands (`start`, `run N`, `run-tick N`, `start-tick`, `reset-window`,
                         `snapshot`, `stop`) on stdin instead of using a duration
  --seconds N            how long to run after the first bot joins; default 60
  --view-distance N      what the bots ask for; default 10
  --seed N               default 12345
  --explore-speed B      blocks a second an explore bot flies; default 22 (as fast as chunks come)
  --explore-distance B   stop exploring after B blocks, then hold position; default unlimited
  --pvp B                fight bots also attack each other (true or false); default true
  --crits                fight bots swing at a sword's full strength (every 13 ticks) and jump into every
                         other swing, landing it while falling: a critical hit, then a sweep from the
                         ground (give them swords); for PvP benches (crit and sweep particles)
  --name PREFIX          bot names: PREFIX0, PREFIX1...; default Bot
  --brand B              the client brand sent in configuration (minecraft:brand); default none; with
                         sunrise, the bot also echoes a Sunrise server's mod list and content digest
  --height H             blocks above spawn the bots fly at (walk, explore, idle); default 24
  --leash B              turns a traveling random bot back toward home after crossing B blocks from
                         home (movement and streaming can still extend past B); default unlimited
  --rehome               a server teleport of more than 32 blocks moves the bot's home there (where it walks,
                         how high it flies), so a server can spread the bots (tools/bench.py --spread)
  --ground               claim the ground in every move (with --height 0 on a flat world: walking
                         on it; higher, or over water: a no-fall or jesus cheat, to test an anticheat)
  --give SLOT:ID:COUNT,...  creative-slot packets sent once joined (inventory menu slot, item
                         registry id, count), to test what a server takes
  --click X,Y,Z:SLOT:BUTTON:MODE  3 s after joining, open the block at X,Y,Z (a chest), then a second later
                         click SLOT of its window (ServerboundContainerClickPacket), to test what a server takes
  --raw TICK:ID:HEX,...  raw serverbound play packets (id, body in hex) sent TICK ticks after joining,
                         to test what a server takes
  --report FILE          a JSON summary at the end (- prints it after the per-second lines)
  --capture FILE         record the first bot's play packets (milliseconds since it joined, id, body)
                         for crates/sunrise-protocol/examples/net_replay.rs
";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Behaviour {
    Idle,
    Stand,
    Hotbar,
    Walk,
    Explore,
    Fight,
    Random,
    FloodMove,
    FloodAcks,
    FloodPackets,
    FloodChunks,
    FloodUse,
    FloodClick,
    FloodSuggest,
    FloodBook,
    FloodSign,
    FloodRecipe,
}

impl Behaviour {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Stand => "stand",
            Self::Hotbar => "hotbar",
            Self::Walk => "walk",
            Self::Explore => "explore",
            Self::Fight => "fight",
            Self::Random => "random",
            Self::FloodMove => "flood-move",
            Self::FloodAcks => "flood-acks",
            Self::FloodPackets => "flood-packets",
            Self::FloodChunks => "flood-chunks",
            Self::FloodUse => "flood-use",
            Self::FloodClick => "flood-click",
            Self::FloodSuggest => "flood-suggest",
            Self::FloodBook => "flood-book",
            Self::FloodSign => "flood-sign",
            Self::FloodRecipe => "flood-recipe",
        }
    }
}

struct Options {
    host: String,
    port: u16,
    bots: usize,
    behaviour: String,
    join_every: f64,
    seconds: u64,
    controlled: bool,
    view_distance: i8,
    seed: u64,
    explore_speed: f64,
    explore_distance: f64,
    pvp: bool,
    /// The players or entity UUIDs to attack, how long after joining to start,
    /// and how many rounds.
    attack: Option<String>,
    attack_after: f64,
    attack_rounds: u32,
    no_swing: bool,
    /// --crits: fight bots alternate jumped critical hits and sweeps at a sword's cooldown.
    crits: bool,
    flood: usize,
    /// None uses vanilla estimation; --ack-mode 64 requests a fixed rate.
    ack_rate: Option<f32>,
    /// --hold-acks: the file whose presence holds the batch ACKs back.
    hold_acks: Option<std::path::PathBuf>,
    scene_ticks: bool,
    no_read: bool,
    no_loaded: bool,
    height: f64,
    ground: bool,
    /// --rehome: a server teleport of more than `REHOME_BLOCKS` moves the bot's home there.
    rehome: bool,
    /// --leash: how far from home a random bot flies before it turns back.
    leash: f64,
    /// --raw: (tick after joining, packet id, body).
    raw: Vec<(u64, i32, Vec<u8>)>,
    /// ServerboundSetCreativeModeSlotPackets to send once joined: (slot, item id, count).
    give: Vec<(i16, i32, i32)>,
    /// --click: the block to open, then the slot, button and click type in its window.
    click: Option<([i32; 3], i16, i8, i32)>,
    name: String,
    /// The `minecraft:brand` to send, if any.
    brand: Option<String>,
    report: Option<String>,
    /// --capture: where the first bot's play packets go.
    capture: Option<String>,
}

fn options() -> Result<Options, String> {
    let mut o = Options {
        host: "127.0.0.1".into(),
        port: 25565,
        bots: 10,
        behaviour: "mixed".into(),
        join_every: 1.0,
        seconds: 60,
        controlled: false,
        view_distance: 10,
        seed: 12345,
        explore_speed: 22.0,
        explore_distance: f64::INFINITY,
        pvp: true,
        attack: None,
        attack_after: 5.0,
        attack_rounds: u32::MAX,
        no_swing: false,
        crits: false,
        flood: 100,
        ack_rate: None,
        hold_acks: None,
        scene_ticks: false,
        no_read: false,
        no_loaded: false,
        height: 24.0,
        ground: false,
        rehome: false,
        leash: f64::INFINITY,
        raw: Vec::new(),
        give: Vec::new(),
        click: None,
        name: "Bot".into(),
        report: None,
        capture: None,
        brand: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "-h" || arg == "--help" {
            print!("{HELP}");
            std::process::exit(0);
        }
        if arg == "--scene-ticks" {
            o.scene_ticks = true;
            continue;
        }
        if arg == "--no-read" {
            o.no_read = true;
            continue;
        }
        if arg == "--no-swing" {
            o.no_swing = true;
            continue;
        }
        if arg == "--crits" {
            o.crits = true;
            continue;
        }
        if arg == "--no-loaded" {
            o.no_loaded = true;
            continue;
        }
        if arg == "--controlled" {
            o.controlled = true;
            continue;
        }
        if arg == "--rehome" {
            o.rehome = true;
            continue;
        }
        if arg == "--ground" {
            o.ground = true;
            continue;
        }
        let value = args.next().ok_or(format!("{arg} needs a value"))?;
        let number = |what: &str| format!("{arg} needs {what}, not {value:?}");
        match arg.as_str() {
            "--server" => {
                let (host, port) = value.rsplit_once(':').unwrap_or((&value, "25565"));
                o.host = host.into();
                o.port = port.parse().map_err(|_| number("a port"))?;
            }
            "--bots" => o.bots = value.parse().map_err(|_| number("a number"))?,
            "--behaviour" => o.behaviour = value,
            "--join-every" => o.join_every = value.parse().map_err(|_| number("seconds"))?,
            "--seconds" => o.seconds = value.parse().map_err(|_| number("seconds"))?,
            "--view-distance" => o.view_distance = value.parse().map_err(|_| number("2 to 32"))?,
            "--seed" => o.seed = value.parse().map_err(|_| number("a number"))?,
            "--explore-speed" => {
                o.explore_speed = value.parse().map_err(|_| number("blocks a second"))?;
            }
            "--leash" => {
                o.leash = value.parse().map_err(|_| number("positive blocks"))?;
                if !o.leash.is_finite() || o.leash <= 0.0 {
                    return Err(number("positive blocks"));
                }
            }
            "--explore-distance" => {
                o.explore_distance = value.parse().map_err(|_| number("positive blocks"))?;
                if !o.explore_distance.is_finite() || o.explore_distance <= 0.0 {
                    return Err(number("positive finite blocks"));
                }
            }
            "--pvp" => o.pvp = value.parse().map_err(|_| number("true or false"))?,
            "--ack-mode" => {
                o.ack_rate = match value.as_str() {
                    "vanilla" => None,
                    "64" => Some(64.0),
                    _ => return Err(format!("--ack-mode {value}: use vanilla or 64")),
                };
            }
            "--hold-acks" => o.hold_acks = Some(value.into()),
            "--flood" => o.flood = value.parse().map_err(|_| number("packets a tick"))?,
            "--attack" => o.attack = Some(value),
            "--attack-after" => o.attack_after = value.parse().map_err(|_| number("seconds"))?,
            "--attack-rounds" => o.attack_rounds = value.parse().map_err(|_| number("a number"))?,
            "--name" => o.name = value,
            "--report" => o.report = Some(value),
            "--capture" => o.capture = Some(value),
            "--brand" => o.brand = Some(value),
            "--give" => {
                for part in value.split(',') {
                    let n: Vec<&str> = part.split(':').collect();
                    let parsed = match n[..] {
                        [s, i, c] => s.parse().ok().zip(i.parse().ok()).zip(c.parse().ok()),
                        _ => None,
                    };
                    let ((slot, item), count) = parsed.ok_or_else(|| number("SLOT:ID:COUNT"))?;
                    o.give.push((slot, item, count));
                }
            }
            "--click" => {
                let bad = || number("X,Y,Z:SLOT:BUTTON:MODE");
                let n: Vec<&str> = value.split(':').collect();
                let [at, slot, button, mode] = n[..] else {
                    return Err(bad());
                };
                let at: Vec<i32> = at
                    .split(',')
                    .map(str::parse)
                    .collect::<Result<_, _>>()
                    .map_err(|_| bad())?;
                let at = <[i32; 3]>::try_from(at).map_err(|_| bad())?;
                let parse = |s: &str| s.parse::<i32>().map_err(|_| bad());
                o.click = Some((at, parse(slot)? as i16, parse(button)? as i8, parse(mode)?));
            }
            "--raw" => {
                for part in value.split(',') {
                    let bad = || number("TICK:ID:HEX");
                    let [tick, id, hex] = part.split(':').collect::<Vec<_>>()[..] else {
                        return Err(bad());
                    };
                    let body = (0..hex.len())
                        .step_by(2)
                        .map(|i| {
                            hex.get(i..i + 2)
                                .and_then(|b| u8::from_str_radix(b, 16).ok())
                        })
                        .collect::<Option<Vec<u8>>>()
                        .ok_or_else(bad)?;
                    o.raw.push((
                        tick.parse().map_err(|_| bad())?,
                        id.parse().map_err(|_| bad())?,
                        body,
                    ));
                }
            }
            "--height" => o.height = value.parse().map_err(|_| number("blocks"))?,
            _ => return Err(format!("unknown option {arg}; --help lists them")),
        }
    }
    const BEHAVIOURS: [&str; 18] = [
        "idle",
        "walk",
        "explore",
        "fight",
        "random",
        "mixed",
        "stand",
        "hotbar",
        "flood-move",
        "flood-acks",
        "flood-packets",
        "flood-chunks",
        "flood-use",
        "flood-click",
        "flood-suggest",
        "flood-book",
        "flood-sign",
        "flood-recipe",
    ];
    if !BEHAVIOURS.contains(&o.behaviour.as_str()) {
        return Err(format!(
            "--behaviour {}: use idle, walk, explore, fight, random, mixed or a flood behaviour (--help lists them)",
            o.behaviour
        ));
    }
    if !o.join_every.is_finite() || o.join_every < 0.0 || o.bots == 0 {
        return Err(
            "--join-every must be finite and nonnegative and --bots must be positive".into(),
        );
    }
    Ok(o)
}

/// What one bot is doing, shared between its reader and its ticks.
#[derive(Default)]
struct Bot {
    explore_complete: AtomicBool,
    server_time: Mutex<Option<i64>>,
    online: AtomicBool,
    ready: AtomicBool,
    completed_tick: AtomicU64,
    moves: AtomicU64,
    hotbar: AtomicU64,
    placements: AtomicU64,
    activity_ticks: [AtomicU64; 6],
    debug: AtomicBool,
    window_trace: Mutex<BotTrace>,
    writer: OnceLock<Arc<Mutex<ConnWriter>>>,
    chunks: AtomicU64,
    /// Chunks received while the bot already held them (no ForgetLevelChunk in between).
    resent: AtomicU64,
    /// Different chunks received over the run.
    unique: AtomicU64,
    forgotten: AtomicU64,
    /// Teleports after the spawn one: the server refused a move.
    pulled_back: AtomicU64,
    /// Ticks the bot couldn't move because it didn't hold its chunk yet.
    waited: AtomicU64,
    /// Attack packets sent (fight bots and --attack).
    attacks: AtomicU64,
    /// The entities the server tells the bot about (fight bots only).
    entities: Mutex<Entities>,
    /// The chunks the bot holds (ClientChunkCache).
    held: Mutex<HashSet<(i32, i32)>>,
    /// Where the server last put the bot (a teleport), to start from.
    position: Mutex<Position>,
    error: Mutex<Option<String>>,
    joined_after_ms: AtomicU64,
    /// The connection's byte counters (wire bytes, after compression and encryption), set once it is open.
    counters: OnceLock<Arc<Counters>>,
    /// The bot stopped reading (--no-read).
    deaf: AtomicBool,
    /// `--attack`: each target's UUID and, once AddEntity showed it, its entity id.
    target: Mutex<Vec<(u128, Option<i32>)>>,
    /// The last SetHealth.
    health: Mutex<Option<f32>>,
}

#[derive(Default)]
struct Position {
    sent: [f64; 3],
    acknowledged: Option<[f64; 3]>,
    pending: Option<[f64; 3]>,
}

impl Position {
    fn resolve(&self, position: [f64; 3], relatives: i32) -> [f64; 3] {
        std::array::from_fn(|i| {
            if relatives & (1 << i) != 0 {
                self.sent[i] + position[i]
            } else {
                position[i]
            }
        })
    }
}

#[derive(Default)]
struct RunControl {
    started: AtomicBool,
    stopped: AtomicBool,
    until: Mutex<Option<Instant>>,
}

impl RunControl {
    fn finished(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
            || lock(&self.until).is_some_and(|u| Instant::now() >= u)
    }
    fn wait_for_join_slot(&self, next: Instant) -> bool {
        while !self.finished() && Instant::now() < next {
            thread::park_timeout(next.saturating_duration_since(Instant::now()));
        }
        !self.finished()
    }
}

impl Bot {
    fn bytes_in(&self) -> u64 {
        self.counters
            .get()
            .map_or(0, |c| c.bytes_in.load(Ordering::Relaxed).max(0) as u64)
    }
    fn bytes_out(&self) -> u64 {
        self.counters
            .get()
            .map_or(0, |c| c.bytes_out.load(Ordering::Relaxed).max(0) as u64)
    }
}

/// Nearest-rank percentile (`p` in 0..=100) of an ascending-sorted slice; 0 when it is empty.
fn percentile(sorted: &[u64], p: u64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (p * sorted.len() as u64).div_ceil(100).max(1) as usize;
    sorted[rank - 1]
}

/// Join-time summary in milliseconds over the bots that got in: count, p50, p99 and max.
fn join_summary(mut times: Vec<u64>) -> serde_json::Value {
    times.sort_unstable();
    json!({
        "count": times.len(),
        "p50_ms": percentile(&times, 50),
        "p99_ms": percentile(&times, 99),
        "max_ms": times.last().copied().unwrap_or(0),
    })
}

/// An `--attack` target's UUID: a UUID as written (`8-4-4-4-12` hex), else
/// the offline UUID of the player with that name (a name has no `-`).
fn target_uuid(name: &str) -> u128 {
    let hex: String = name.chars().filter(|&c| c != '-').collect();
    match u128::from_str_radix(&hex, 16) {
        Ok(uuid) if name.contains('-') && hex.len() == 32 => uuid,
        _ => offline_uuid(name),
    }
}

/// SplitMix64 generator for repeatable per-bot action draws (actual paths still depend on chunks, entities and teleports).
struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Vanilla's bare-hand attack speed is 4 a second: a full-strength swing every 20 / 4 ticks.
const ATTACK_COOLDOWN_TICKS: u32 = 5;
/// How far, in blocks, a fight bot strikes (the survival entity interaction range is 3).
const ATTACK_REACH: f64 = 2.5;
/// A fight bot walks up to this horizontal distance, so it does not stand inside its target.
const CLOSE_IN: f64 = 1.5;
/// Walking speed in blocks a tick.
const FIGHT_STEP: f64 = 0.215;
/// `LivingEntity.DATA_HEALTH_ID`: only living entities carry it, and it is sent once it differs from 1.
const HEALTH_DATA: u8 = 9;

/// What a fight bot knows of one entity.
#[derive(Clone, Debug, PartialEq)]
struct Tracked {
    uuid: u128,
    pos: [f64; 3],
    /// Set once the server sends the health of the entity, which only living entities have.
    health: Option<f32>,
}

/// The entities around a bot, from AddEntity, the move packets, SetEntityData and RemoveEntities.
/// Ordered by id, so ties between equally near targets always go to the same entity.
#[derive(Default)]
struct Entities(BTreeMap<i32, Tracked>);

impl Entities {
    fn update(&mut self, id: i32, body: &[u8]) {
        let Ok(packet) = play::Clientbound::decode(id, body) else {
            return;
        };
        match packet {
            play::Clientbound::AddEntity(p) => {
                self.0.insert(
                    p.id,
                    Tracked {
                        uuid: p.uuid,
                        pos: p.position,
                        health: None,
                    },
                );
            }
            play::Clientbound::MoveEntityPos(play::MoveEntityPos(m))
            | play::Clientbound::MoveEntityPosRot(play::MoveEntityPosRot(m)) => {
                if let (Some(e), Some(delta)) = (self.0.get_mut(&m.id), &m.delta) {
                    e.pos = delta.end(e.pos);
                }
            }
            play::Clientbound::EntityPositionSync(p) => {
                if let Some(e) = self.0.get_mut(&p.id) {
                    e.pos = p.path.end();
                }
            }
            play::Clientbound::SetEntityData(p) => {
                if let Some(e) = self.0.get_mut(&p.id) {
                    for (index, _, value) in &p.values {
                        if *index == HEALTH_DATA
                            && let entity_data::Value::Float(health) = value
                        {
                            e.health = Some(*health);
                        }
                    }
                }
            }
            play::Clientbound::RemoveEntities(p) => {
                for id in p.ids {
                    self.0.remove(&id);
                }
            }
            _ => {}
        }
    }

    /// The nearest living entity that is not dead; other bots only when `pvp`.
    fn nearest(&self, from: [f64; 3], pvp: bool, bots: &HashSet<u128>) -> Option<(i32, [f64; 3])> {
        let mut best: Option<(f64, i32, [f64; 3])> = None;
        for (id, e) in &self.0 {
            if !e.health.is_some_and(|h| h > 0.0) || (!pvp && bots.contains(&e.uuid)) {
                continue;
            }
            let d = distance(from, e.pos);
            if best.is_none_or(|(b, ..)| d < b) {
                best = Some((d, *id, e.pos));
            }
        }
        best.map(|(_, id, pos)| (id, pos))
    }
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// A sword's attack speed is 1.6 a second: full strength 20 / 1.6 = 12.5 ticks after a swing.
const SWORD_COOLDOWN_TICKS: u32 = 13;
/// `LivingEntity.getJumpPower`: a jump's first upward motion, in blocks a tick.
const JUMP_POWER: f64 = 0.42;

/// `--crits`: a fight bot that swings at a sword's full strength and jumps into every other swing, so
/// it lands while falling (`Player.attack`'s critical hit: falling, not on the ground, full strength),
/// and the next one from the ground (a sweep: on the ground, full strength, a sword).
#[derive(Default)]
struct Crits {
    /// Vertical motion while in the air (`LivingEntity.travel`: minus 0.08 a tick, times 0.98).
    jump: Option<f64>,
    ground: f64,
    /// The next swing is the jumped one.
    crit_next: bool,
}

impl Crits {
    fn airborne(&self) -> bool {
        self.jump.is_some()
    }

    /// One tick: walk up to the target and, with a full cooldown, strike; jump ahead of a crit's swing.
    fn tick(
        &mut self,
        pos: &mut [f64; 3],
        target: (i32, [f64; 3]),
        since: &mut u32,
    ) -> Option<i32> {
        if let Some(v) = self.jump {
            pos[1] += v;
            if pos[1] <= self.ground {
                pos[1] = self.ground;
                self.jump = None;
            } else {
                self.jump = Some((v - 0.08) * 0.98);
            }
        } else {
            self.ground = pos[1];
            // A jump takes 6 ticks to its top: start it so the cooldown ends on the way down.
            if self.crit_next && *since + 8 >= SWORD_COOLDOWN_TICKS {
                self.jump = Some(JUMP_POWER);
            }
        }
        let falling = self.jump.is_some_and(|v| v < 0.0);
        if self.crit_next && !falling {
            *since = since.saturating_add(1);
            fight_step(pos, target.1);
            return None;
        }
        let hit = fight_tick(pos, target, since, SWORD_COOLDOWN_TICKS);
        if hit.is_some() {
            self.crit_next = !self.crit_next;
        }
        hit
    }
}

/// One tick of a fighting bot with a target: walk up to it, and strike once the cooldown is over.
/// Returns the entity to attack. `since_attack` counts ticks since the last swing.
fn fight_tick(
    pos: &mut [f64; 3],
    target: (i32, [f64; 3]),
    since_attack: &mut u32,
    cooldown: u32,
) -> Option<i32> {
    *since_attack = since_attack.saturating_add(1);
    let (id, at) = target;
    fight_step(pos, at);
    if *since_attack >= cooldown && distance(*pos, at) <= ATTACK_REACH {
        *since_attack = 0;
        return Some(id);
    }
    None
}

/// Walk toward `at`, stopping `CLOSE_IN` short of it.
fn fight_step(pos: &mut [f64; 3], at: [f64; 3]) {
    let (dx, dz) = (at[0] - pos[0], at[2] - pos[2]);
    let horizontal = dx.hypot(dz);
    if horizontal > CLOSE_IN {
        let step = FIGHT_STEP.min(horizontal - CLOSE_IN);
        pos[0] += dx / horizontal * step;
        pos[2] += dz / horizontal * step;
    }
}

/// A server teleport farther than this from where the bot was moves its home (--rehome).
const REHOME_BLOCKS: f64 = 32.0;

/// Whether a teleport from `from` to `to` moved the bot far enough to count as a new home.
fn rehomed(from: [f64; 3], to: [f64; 3]) -> bool {
    distance(from, to) > REHOME_BLOCKS
}

/// The heading back home for a bot that is past its leash, if it is.
fn heading_home(pos: [f64; 3], home: [f64; 3], leash: f64) -> Option<f64> {
    let (dx, dz) = (home[0] - pos[0], home[2] - pos[2]);
    (dx.hypot(dz) > leash).then(|| dz.atan2(dx))
}

/// What a `random` bot is doing right now.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Activity {
    Wander,
    Travel,
    Stand,
    Hotbar,
    Hunt,
    Build,
}

impl Activity {
    /// The next activity and how many ticks it lasts (4 to 16 s), from the bot's own random source.
    fn pick(random: &mut Random) -> (Self, u64) {
        let activity = match (random.unit() * 100.0) as u32 {
            0..30 => Self::Wander,
            30..50 => Self::Travel,
            50..60 => Self::Stand,
            60..70 => Self::Hotbar,
            70..85 => Self::Hunt,
            _ => Self::Build,
        };
        (activity, 80 + (random.unit() * 240.0) as u64)
    }
}

struct ActivitySchedule {
    random: Random,
    activity: Activity,
    until: u64,
}

impl ActivitySchedule {
    fn new(seed: u64) -> Self {
        Self {
            random: Random(seed ^ 0xD1B5_4A32_D192_ED03),
            activity: Activity::Stand,
            until: 0,
        }
    }

    fn advance(&mut self, tick: u64) -> bool {
        if tick < self.until {
            return false;
        }
        let (activity, duration) = Activity::pick(&mut self.random);
        self.activity = activity;
        self.until = tick + duration;
        true
    }
}

fn build_packet(pos: [f64; 3], sequence: i32, random: &mut Random) -> Option<play::UseItemOn> {
    let [x, y, z] = pos;
    if !(-29_999_996.0..29_999_996.0).contains(&x)
        || !(-2044.0..2048.0).contains(&y)
        || !(-29_999_996.0..29_999_996.0).contains(&z)
    {
        return None;
    }
    Some(play::UseItemOn {
        hand: 0,
        pos: [
            x.floor() as i32 + (random.unit() * 7.0) as i32 - 3,
            y.floor() as i32 - 1 - (random.unit() * 3.0) as i32,
            z.floor() as i32 + (random.unit() * 7.0) as i32 - 3,
        ],
        face: 1,
        cursor: [0.5, 1.0, 0.5],
        inside: false,
        world_border: false,
        sequence,
    })
}

/// How far a hunting bot goes for a mob.
const HUNT_RANGE: f64 = 48.0;

/// One tick of walking to random points around the spawn, at sprint speed (5.6 blocks a second).
fn walk_step(
    pos: &mut [f64; 3],
    target: &mut [f64; 3],
    spawn: [f64; 3],
    cruise: f64,
    random: &mut Random,
) -> bool {
    let (dx, dz) = (target[0] - pos[0], target[2] - pos[2]);
    let distance = dx.hypot(dz);
    if distance < 1.0 {
        let angle = random.unit() * std::f64::consts::TAU;
        let reach = 8.0 + random.unit() * 40.0;
        *target = [
            spawn[0] + angle.cos() * reach,
            cruise,
            spawn[2] + angle.sin() * reach,
        ];
        true
    } else {
        let step = 0.28_f64.min(distance);
        pos[0] += dx / distance * step;
        pos[2] += dz / distance * step;
        false
    }
}

/// One bot thread that panics poisons the locks it held; the others and the report go on.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn raw(id: i32, write: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(id);
    write(&mut w);
    w.data
}

/// Item ids of the pinned version (26.3's item registry).
const STONE: i32 = 1;
const WRITABLE_BOOK: i32 = 1371;

/// The `i`th packet of a costly flood this tick, the bot at `pos`; none for other behaviours.
fn costly(
    behaviour: Behaviour,
    i: usize,
    sequence: i32,
    pos: [f64; 3],
    random: &mut Random,
) -> Option<Vec<u8>> {
    use ids::play::serverbound as sb;
    static LONG_COMMAND: LazyLock<String> =
        LazyLock::new(|| format!("/msg {}", "x".repeat(30_000)));
    static BOOK: LazyLock<Vec<u8>> = LazyLock::new(|| {
        play::Serverbound::EditBook(play::EditBook {
            slot: 0,
            pages: vec!["a".repeat(1024); 100],
            title: None,
        })
        .encode()
    });
    let block = pos.map(|v| v.floor() as i32);
    let packet = match behaviour {
        Behaviour::FloodUse => {
            // A block within reach: place stone there, or break what is there.
            let at = [0, 1, 2].map(|k| block[k] + (random.unit() * 7.0) as i32 - 3);
            if i.is_multiple_of(2) {
                play::Serverbound::UseItemOn(play::UseItemOn {
                    hand: 0,
                    pos: at,
                    face: 1,
                    cursor: [0.5, 1.0, 0.5],
                    inside: false,
                    world_border: false,
                    sequence,
                })
            } else {
                play::Serverbound::PlayerAction(play::PlayerAction {
                    action: 0,
                    pos: at,
                    direction: 1,
                    sequence,
                })
            }
        }
        Behaviour::FloodClick => play::Serverbound::ContainerClick(play::ContainerClick {
            container: 0,
            state: 0,
            slot: 36 + (i % 9) as i16,
            button: 0,
            input: 0,
            changed: Vec::new(),
            carried: None,
        }),
        Behaviour::FloodSuggest => {
            let text = if i.is_multiple_of(2) {
                "/"
            } else {
                LONG_COMMAND.as_str()
            };
            return Some(raw(sb::COMMAND_SUGGESTION, |w| {
                w.varint(sequence);
                w.string(text);
            }));
        }
        Behaviour::FloodBook => return Some(BOOK.clone()),
        Behaviour::FloodSign => play::Serverbound::SignUpdate(play::SignUpdate {
            pos: [block[0], block[1] - 1, block[2]],
            lines: std::array::from_fn(|_| "a".repeat(384)),
            front: true,
        }),
        Behaviour::FloodRecipe => play::Serverbound::PlaceRecipe(recipes::PlaceRecipe {
            container: 0,
            recipe: (i % 2042) as i32,
            use_max: true,
        }),
        _ => return None,
    };
    Some(packet.encode())
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Handshake, offline login and configuration; returns the connection in the play state.
fn join(o: &Options, name: &str) -> Result<Connection, String> {
    let mut c = Connection::connect(&o.host, o.port, Duration::from_secs(10)).map_err(err)?;
    c.send(
        &handshake::Serverbound::Intention(Intention {
            protocol: PROTOCOL_VERSION,
            host: o.host.clone(),
            port: o.port,
            intent: handshake::LOGIN,
        })
        .encode(),
    )
    .map_err(err)?;
    c.send(
        &login::Serverbound::Hello(ServerHello {
            name: name.into(),
            uuid: offline_uuid(name),
        })
        .encode(),
    )
    .map_err(err)?;
    loop {
        let (id, body) = c.recv().map_err(err)?;
        match login::Clientbound::decode(id, &body).map_err(err)? {
            login::Clientbound::Compression(p) => c.set_compression(p.threshold),
            login::Clientbound::LoginFinished(_) => {
                c.send(&login::Serverbound::LoginAcknowledged(Empty).encode())
                    .map_err(err)?;
                break;
            }
            login::Clientbound::Disconnect(p) => return Err(format!("refused: {}", p.reason_json)),
            login::Clientbound::Hello(_) => {
                return Err("the server is in online mode; bots need online-mode=false".into());
            }
            login::Clientbound::CustomQuery(p) => c
                .send(
                    &login::Serverbound::CustomQueryAnswer(login::CustomQueryAnswer {
                        transaction: p.transaction,
                        payload: None,
                    })
                    .encode(),
                )
                .map_err(err)?,
            login::Clientbound::CookieRequest(p) => c
                .send(
                    &login::Serverbound::CookieResponse(login::CookieResponse {
                        key: p.key,
                        payload: None,
                    })
                    .encode(),
                )
                .map_err(err)?,
            login::Clientbound::Unknown(..) => {}
        }
    }
    configure(c, o.view_distance, o.brand.as_deref())
}

/// The configuration phase as a client: brand, known packs and the Sunrise mod and content checks.
fn configure(
    mut c: Connection,
    view_distance: i8,
    brand: Option<&str>,
) -> Result<Connection, String> {
    use ids::configuration::clientbound as cb;
    c.send(
        &configuration::Serverbound::ClientInformation(configuration::ClientInformation::new(
            view_distance,
        ))
        .encode(),
    )
    .map_err(err)?;
    // ClientBrandRetriever: vanilla's client says "vanilla", Sunrise's "sunrise".
    if let Some(brand) = brand {
        let mut w = Writer::new();
        w.string(brand);
        c.send(
            &configuration::Serverbound::CustomPayload(configuration::CustomPayload {
                channel: "minecraft:brand".into(),
                data: w.data,
            })
            .encode(),
        )
        .map_err(err)?;
    }
    // A Sunrise server sends its mod list after our brand, takes our known-packs answer and compares the lists
    // then, so the list must be echoed first: the bot holds that answer until it has.
    let mut server_is_sunrise = false;
    let mut mods_declared = false;
    let mut held_packs = None;
    loop {
        let (id, body) = c.recv().map_err(err)?;
        let reply = match id {
            cb::SELECT_KNOWN_PACKS
            | cb::CUSTOM_PAYLOAD
            | cb::KEEP_ALIVE
            | cb::PING
            | cb::CODE_OF_CONDUCT
            | cb::COOKIE_REQUEST
            | cb::DISCONNECT
            | cb::FINISH_CONFIGURATION => {
                match configuration::Clientbound::decode(id, &body).map_err(err)? {
                    configuration::Clientbound::CustomPayload(p) => {
                        server_is_sunrise |= is_sunrise_brand(&p);
                        let Some(answer) = raw_protocol_answer(brand, &p)? else {
                            continue;
                        };
                        let declares_mods = answer.channel == sunrise_protocol::mod_list::CHANNEL;
                        c.send(&configuration::Serverbound::CustomPayload(answer).encode())
                            .map_err(err)?;
                        if declares_mods {
                            mods_declared = true;
                            if let Some(packs) = held_packs.take() {
                                c.send(
                                    &configuration::Serverbound::SelectKnownPacks(packs).encode(),
                                )
                                .map_err(err)?;
                            }
                        }
                        continue;
                    }
                    configuration::Clientbound::SelectKnownPacks(p)
                        if brand == Some("sunrise") && server_is_sunrise && !mods_declared =>
                    {
                        held_packs = Some(p);
                        continue;
                    }
                    configuration::Clientbound::SelectKnownPacks(p) => {
                        configuration::Serverbound::SelectKnownPacks(p)
                    }
                    configuration::Clientbound::KeepAlive(p) => {
                        configuration::Serverbound::KeepAlive(p)
                    }
                    configuration::Clientbound::Ping(p) => configuration::Serverbound::Pong(p),
                    configuration::Clientbound::CodeOfConduct(_) => {
                        configuration::Serverbound::AcceptCodeOfConduct(Empty)
                    }
                    configuration::Clientbound::CookieRequest(p) => {
                        configuration::Serverbound::CookieResponse(configuration::CookieResponse {
                            key: p.key,
                            payload: None,
                        })
                    }
                    configuration::Clientbound::Disconnect(p) => {
                        let reason = sunrise_protocol::text::plain(&p.reason, &Default::default());
                        return Err(format!("disconnected during configuration: {reason}"));
                    }
                    configuration::Clientbound::FinishConfiguration(_) => {
                        c.send(&configuration::Serverbound::FinishConfiguration(Empty).encode())
                            .map_err(err)?;
                        return Ok(c);
                    }
                    _ => continue,
                }
            }
            _ => continue,
        };
        c.send(&reply.encode()).map_err(err)?;
    }
}

/// `sunrise-client`'s `content_identity::CHANNEL`; this crate does not depend on the client.
const BLOCK_REGISTRY: &str = "sunrise:block_registry";

/// Whether a server's configuration payload is its `minecraft:brand` saying "sunrise".
fn is_sunrise_brand(payload: &configuration::CustomPayload) -> bool {
    payload.channel == "minecraft:brand"
        && sunrise_protocol::buf::Reader::new(&payload.data)
            .string(32767)
            .is_ok_and(|brand| brand == "sunrise")
}

/// Only a bot claiming Sunrise support answers a Sunrise server's configuration payloads: the raw-protocol
/// Query with an empty offer, and the mod list and the content-registry digest by echoing them, since the bot
/// stands for a client that has exactly the server's mods and content.
fn raw_protocol_answer(
    brand: Option<&str>,
    payload: &configuration::CustomPayload,
) -> Result<Option<configuration::CustomPayload>, String> {
    use sunrise_protocol::payload_negotiation::{CHANNEL, Control, Manifest};
    if brand != Some("sunrise") {
        return Ok(None);
    }
    if payload.channel == sunrise_protocol::mod_list::CHANNEL || payload.channel == BLOCK_REGISTRY {
        return Ok(Some(payload.clone()));
    }
    if payload.channel != CHANNEL {
        return Ok(None);
    }
    match Control::decode(&payload.data).map_err(err)? {
        Control::Query => Ok(Some(configuration::CustomPayload {
            channel: CHANNEL.into(),
            data: Control::Offer(Manifest::default()).encode().map_err(err)?,
        })),
        Control::Offer(_) => Ok(None),
    }
}

/// `--capture`: one record per play packet, little-endian: u32 milliseconds since the
/// bot joined, i32 packet id, u32 body length, then the body (without the id).
struct Capture {
    out: std::io::BufWriter<std::fs::File>,
    start: Instant,
    /// The second last flushed: the process may end before the reader thread does.
    flushed: u32,
}
impl Capture {
    fn create(path: &str) -> Option<Self> {
        match std::fs::File::create(path) {
            Ok(file) => Some(Self {
                out: std::io::BufWriter::new(file),
                start: Instant::now(),
                flushed: 0,
            }),
            Err(e) => {
                eprintln!("--capture {path}: {e}");
                None
            }
        }
    }
    fn record(&mut self, id: i32, body: &[u8]) {
        use std::io::Write;
        let ms = self.start.elapsed().as_millis() as u32;
        let mut head = [0u8; 12];
        head[..4].copy_from_slice(&ms.to_le_bytes());
        head[4..8].copy_from_slice(&id.to_le_bytes());
        head[8..].copy_from_slice(&(body.len() as u32).to_le_bytes());
        let _ = self
            .out
            .write_all(&head)
            .and_then(|()| self.out.write_all(body));
        if ms / 1000 != self.flushed {
            self.flushed = ms / 1000;
            let _ = self.out.flush();
        }
    }
}

struct ObserverContext {
    bots: Arc<Vec<Arc<Bot>>>,
    cohort: Arc<Cohort>,
    stdout: Arc<Mutex<()>>,
    start: Instant,
    name_prefix: String,
}

fn emit_json(stdout: &Mutex<()>, value: &serde_json::Value) {
    let _guard = lock(stdout);
    println!("{value}");
}

fn build_sample(
    bots: &[Arc<Bot>],
    name_prefix: &str,
    start: Instant,
    previous_chunks: Option<u64>,
    snapshot: bool,
) -> (serde_json::Value, u64) {
    let online = bots
        .iter()
        .filter(|b| b.ready.load(Ordering::SeqCst) && b.online.load(Ordering::SeqCst))
        .count();
    let total = |f: fn(&Bot) -> &AtomicU64| -> u64 {
        bots.iter().map(|b| f(b).load(Ordering::Relaxed)).sum()
    };
    let chunks = total(|b| &b.chunks);
    let failed = bots.iter().filter(|b| lock(&b.error).is_some()).count();
    let mut sample = json!({
        "t": start.elapsed().as_secs(),
        "online": online,
        "failed": failed,
        "joined": bots.iter().filter(|b| b.ready.load(Ordering::SeqCst)).count(),
        "bot_ticks": total(|b| &b.completed_tick),
        "chunks": chunks,
        "chunks_per_second": previous_chunks.map_or(0, |prev| chunks.saturating_sub(prev)),
        "unique": total(|b| &b.unique),
        "forgotten": total(|b| &b.forgotten),
        "resent": total(|b| &b.resent),
        "pulled_back": total(|b| &b.pulled_back),
        "waited_ticks": total(|b| &b.waited),
        "attacks": total(|b| &b.attacks),
        "moves": total(|b| &b.moves),
        "hotbar": total(|b| &b.hotbar),
        "placements": total(|b| &b.placements),
        "activity_ticks": (0..6)
            .map(|i| bots.iter().map(|b| b.activity_ticks[i].load(Ordering::Relaxed)).sum::<u64>())
            .collect::<Vec<_>>(),
    });
    if snapshot {
        sample["snapshot"] = json!(true);
        sample["positions"] = json!(
            bots.iter()
                .map(|b| {
                    let pos = lock(&b.position).acknowledged?;
                    let chunk = ((pos[0].floor() as i32) >> 4, (pos[2].floor() as i32) >> 4);
                    Some((pos, lock(&b.held).contains(&chunk)))
                })
                .collect::<Vec<_>>()
        );
        sample["per_bot"] = json!(
            bots.iter()
                .enumerate()
                .map(|(i, b)| {
                    let trace = lock(&b.window_trace).clone();
                    json!({
                        "name": format!("{name_prefix}{i}"),
                        "online": b.online.load(Ordering::SeqCst),
                        "ready": b.ready.load(Ordering::SeqCst),
                        "failed": lock(&b.error).is_some(),
                        "bot_ticks": b.completed_tick.load(Ordering::Acquire),
                        "moves": b.moves.load(Ordering::Relaxed),
                        "hotbar": b.hotbar.load(Ordering::Relaxed),
                        "placements": b.placements.load(Ordering::Relaxed),
                        "attacks": b.attacks.load(Ordering::Relaxed),
                        "waited_ticks": b.waited.load(Ordering::Relaxed),
                        "pulled_back": b.pulled_back.load(Ordering::Relaxed),
                        "activity_ticks": (0..6)
                            .map(|k| b.activity_ticks[k].load(Ordering::Relaxed))
                            .collect::<Vec<_>>(),
                        "chunks": b.chunks.load(Ordering::Relaxed),
                        "unique": b.unique.load(Ordering::Relaxed),
                        "forgotten": b.forgotten.load(Ordering::Relaxed),
                        "resent": b.resent.load(Ordering::Relaxed),
                        "start_chunk": trace.start_chunk,
                        "end_chunk": trace.end_chunk,
                        "chunk_transitions": trace.chunk_transitions,
                        "chunks_digest": trace.chunks_digest.hex(),
                        "moves_digest": trace.moves_digest.hex(),
                        "targets_digest": trace.targets_digest.hex(),
                    })
                })
                .collect::<Vec<_>>()
        );
    }
    (sample, chunks)
}

fn finish_read(cohort: Option<&(usize, Arc<Cohort>)>) {
    if let Some((index, cohort)) = cohort {
        cohort.on_bot_offline(*index);
    }
}

fn send_gametime_query(bot: &Bot, name: &str) -> Result<(), String> {
    if !bot.online.load(Ordering::SeqCst) {
        return Err(format!("{name} is offline before gametime query"));
    }
    let Some(writer) = bot.writer.get() else {
        return Err(format!("{name} has no connection writer"));
    };
    lock(writer)
        .send(
            &play::Serverbound::ChatCommand(play::ChatCommand {
                command: "time query gametime".into(),
            })
            .encode(),
        )
        .map_err(|e| format!("{name} failed to send gametime query: {e}"))
}

fn emit_boundary_error(
    bots: &[Arc<Bot>],
    name_prefix: &str,
    start: Instant,
    stdout: &Mutex<()>,
    bot_tick: u64,
    drained_game_tick: Option<i64>,
    reason: &str,
) {
    let (mut sample, _) = build_sample(bots, name_prefix, start, None, true);
    sample["game_tick"] = json!(null);
    sample["drained_game_tick"] = json!(drained_game_tick);
    sample["bot_tick"] = json!(bot_tick);
    sample["boundary_error"] = json!(reason);
    emit_json(stdout, &sample);
}

/// Reads the play state: answers what a client must answer, counts chunks, records teleports.
#[allow(clippy::too_many_arguments)]
fn read(
    mut reader: sunrise_protocol::connection::ConnReader,
    writer: Arc<Mutex<ConnWriter>>,
    bot: Arc<Bot>,
    track: bool,
    observer: Option<ObserverContext>,
    cohort: Option<(usize, Arc<Cohort>)>,
    ack_rate: Option<f32>,
    (hold, mut capture, scene_ticks): (Option<std::path::PathBuf>, Option<Capture>, bool),
) {
    use ids::play::clientbound as cb;
    use ids::play::serverbound as sb;
    let send = |body: Vec<u8>| lock(&writer).send(&body);
    let mut seen = HashSet::new();
    let mut batch = sunrise_protocol::chunk_batch::ChunkBatchSize::default();
    let mut teleports = 0u64;
    // Batch ACKs held back while `hold` exists, each with the rate it would have asked for.
    let mut held: Vec<f32> = Vec::new();
    loop {
        if bot.deaf.load(Ordering::Relaxed) {
            while bot.online.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(100));
            }
            finish_read(cohort.as_ref());
            return;
        }
        let (id, body) = match reader.recv() {
            Ok(packet) => packet,
            Err(e) => {
                if bot.online.swap(false, Ordering::SeqCst) {
                    *lock(&bot.error) = Some(e.to_string());
                }
                finish_read(cohort.as_ref());
                return;
            }
        };
        if let Some(c) = &mut capture {
            c.record(id, &body);
        }
        if !held.is_empty() && hold.as_deref().is_none_or(|p| !p.exists()) {
            for chunks_per_tick in held.drain(..) {
                let _ = send(
                    play::Serverbound::ChunkBatchReceived(play::ChunkBatchReceived {
                        chunks_per_tick,
                    })
                    .encode(),
                );
            }
        }
        let mut r = Reader::new(&body);
        let sent = match id {
            cb::SET_TIME => {
                *lock(&bot.server_time) = r.i64().ok();
                Ok(())
            }
            cb::KEEP_ALIVE => match r.i64() {
                Ok(v) => send(raw(sb::KEEP_ALIVE, |w| w.i64(v))),
                Err(_) => Ok(()),
            },
            cb::PING => match r.i32() {
                Ok(v) => (|| {
                    if scene_ticks
                        && v < 0
                        && v & 1 == 1
                        && let Some([x, y, z]) = lock(&bot.position).acknowledged
                    {
                        send(
                            play::Serverbound::MovePlayerPos(play::MovePlayerPos {
                                x,
                                y,
                                z,
                                flags: 1,
                            })
                            .encode(),
                        )?;
                        send(raw(sb::CLIENT_TICK_END, |_| {}))?;
                    }
                    send(raw(sb::PONG, |w| w.i32(v)))
                })(),
                Err(_) => Ok(()),
            },
            cb::LEVEL_CHUNK_WITH_LIGHT => {
                bot.chunks.fetch_add(1, Ordering::Relaxed);
                if let (Ok(x), Ok(z)) = (r.i32(), r.i32()) {
                    if !lock(&bot.held).insert((x, z)) {
                        bot.resent.fetch_add(1, Ordering::Relaxed);
                    }
                    if seen.insert((x, z)) {
                        bot.unique.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Ok(())
            }
            cb::FORGET_LEVEL_CHUNK => {
                if let Ok(play::Clientbound::ForgetLevelChunk(p)) =
                    play::Clientbound::decode(id, &body)
                    && lock(&bot.held).remove(&(p.pos[0], p.pos[1]))
                {
                    bot.forgotten.fetch_add(1, Ordering::Relaxed);
                }
                Ok(())
            }
            cb::ADD_ENTITY => {
                if let Ok(play::Clientbound::AddEntity(p)) = play::Clientbound::decode(id, &body) {
                    for target in lock(&bot.target).iter_mut() {
                        if target.0 == p.uuid {
                            target.1 = Some(p.id);
                        }
                    }
                }
                if track {
                    lock(&bot.entities).update(id, &body);
                }
                Ok(())
            }
            cb::SET_HEALTH => {
                if let Ok(play::Clientbound::SetHealth(p)) = play::Clientbound::decode(id, &body) {
                    *lock(&bot.health) = Some(p.health);
                }
                Ok(())
            }
            cb::CHUNK_BATCH_START => {
                batch.on_batch_start();
                Ok(())
            }
            cb::CHUNK_BATCH_FINISHED => {
                batch.on_batch_finished(r.varint().unwrap_or(0));
                let chunks_per_tick = ack_rate.unwrap_or_else(|| batch.desired_chunks_per_tick());
                if hold.as_deref().is_some_and(|p| p.exists()) {
                    held.push(chunks_per_tick);
                    Ok(())
                } else {
                    send(
                        play::Serverbound::ChunkBatchReceived(play::ChunkBatchReceived {
                            chunks_per_tick,
                        })
                        .encode(),
                    )
                }
            }
            cb::PLAYER_POSITION => match play::Clientbound::decode(id, &body) {
                Ok(play::Clientbound::PlayerPosition(p)) => {
                    let mut at = lock(&bot.position);
                    let pos = at.resolve(p.position, p.relatives);
                    teleports += 1;
                    if teleports > 1 {
                        bot.pulled_back.fetch_add(1, Ordering::Relaxed);
                    }
                    let result = send(
                        play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
                            id: p.teleport,
                            x: pos[0],
                            y: pos[1],
                            z: pos[2],
                            yaw: p.yaw,
                            pitch: p.pitch,
                        })
                        .encode(),
                    );
                    if result.is_ok() {
                        at.sent = pos;
                        at.acknowledged = Some(pos);
                        at.pending = Some(pos);
                    }
                    result.and_then(|()| {
                        if scene_ticks && teleports == 1 {
                            send(raw(sb::PLAYER_LOADED, |_| {}))
                        } else {
                            Ok(())
                        }
                    })
                }
                _ => Ok(()),
            },
            cb::DEBUG_SAMPLE if observer.is_some() => {
                if let Some(ctx) = observer.as_ref()
                    && let Ok(play::Clientbound::DebugSample(p)) =
                        play::Clientbound::decode(id, &body)
                    && let [_, method, _, _] = p.sample.as_slice()
                {
                    emit_json(&ctx.stdout, &json!({"tick_method_ns": method}));
                    ctx.cohort.on_debug_sample();
                }
                Ok(())
            }
            cb::SYSTEM_CHAT if cohort.is_some() => {
                if let Some((bot_index, ref c)) = cohort
                    && let Ok(play::Clientbound::SystemChat(p)) =
                        play::Clientbound::decode(id, &body)
                {
                    let text = sunrise_protocol::text::plain_with(&p.content, |key| {
                        (key == "commands.time.query.gametime").then_some("bench-gametime %s")
                    });
                    if let Some(tick) = text
                        .strip_prefix("bench-gametime ")
                        .and_then(|tick| tick.parse::<i64>().ok())
                        && let GametimeAction::EmitBoundary {
                            bot_tick,
                            drained_game_tick,
                            game_tick,
                        } = c.on_gametime_reply(bot_index, tick)
                        && let Some(ctx) = observer.as_ref()
                    {
                        let (mut sample, _) =
                            build_sample(&ctx.bots, &ctx.name_prefix, ctx.start, None, true);
                        sample["game_tick"] = json!(game_tick);
                        sample["drained_game_tick"] = json!(drained_game_tick);
                        sample["bot_tick"] = json!(bot_tick);
                        emit_json(&ctx.stdout, &sample);
                    }
                }
                Ok(())
            }
            cb::MOVE_ENTITY_POS
            | cb::MOVE_ENTITY_POS_ROT
            | cb::ENTITY_POSITION_SYNC
            | cb::SET_ENTITY_DATA
            | cb::REMOVE_ENTITIES
                if track =>
            {
                lock(&bot.entities).update(id, &body);
                Ok(())
            }
            cb::DISCONNECT | cb::START_CONFIGURATION => {
                bot.online.store(false, Ordering::SeqCst);
                *lock(&bot.error) = Some(if id == cb::DISCONNECT {
                    format!(
                        "disconnected: {}",
                        String::from_utf8_lossy(&body)
                            .chars()
                            .filter(|c| !c.is_control())
                            .collect::<String>()
                    )
                } else {
                    "sent back to configuration".into()
                });
                finish_read(cohort.as_ref());
                return;
            }
            _ => Ok(()),
        };
        if sent.is_err() {
            bot.online.store(false, Ordering::SeqCst);
            finish_read(cohort.as_ref());
            return;
        }
    }
}

/// One bot: join, then move every 50 ms until `until`.
#[allow(clippy::too_many_arguments)]
fn run_bot(
    o: Arc<Options>,
    index: usize,
    behaviour: Behaviour,
    bots: Arc<HashSet<u128>>,
    all_bots: Arc<Vec<Arc<Bot>>>,
    bot: Arc<Bot>,
    control: Arc<RunControl>,
    cohort: Arc<Cohort>,
    stdout: Arc<Mutex<()>>,
    run_start: Instant,
) {
    if control.finished() {
        return;
    }
    let name = format!("{}{index}", o.name);
    let asked = Instant::now();
    let connection = match join(&o, &name) {
        Ok(c) => c,
        Err(e) => {
            *lock(&bot.error) = Some(e);
            cohort.notify_bot_change();
            return;
        }
    };
    let (reader, writer) = connection.split();
    let _ = bot.counters.set(reader.counters.clone());
    let writer = Arc::new(Mutex::new(writer));
    let _ = bot.writer.set(writer.clone());
    *lock(&bot.target) = o
        .attack
        .iter()
        .flat_map(|names| names.split(','))
        .map(|name| (target_uuid(name), None))
        .collect();
    bot.online.store(true, Ordering::SeqCst);
    let read_thread = {
        let (writer, bot) = (writer.clone(), bot.clone());
        let track = matches!(behaviour, Behaviour::Fight | Behaviour::Random);
        let capture = (index == 0)
            .then(|| o.capture.as_deref().and_then(Capture::create))
            .flatten();
        let observer = (o.controlled && index == 0).then(|| ObserverContext {
            bots: all_bots.clone(),
            cohort: cohort.clone(),
            stdout: stdout.clone(),
            start: run_start,
            name_prefix: o.name.clone(),
        });
        let reader_cohort = o.controlled.then(|| (index, cohort.clone()));
        let scene_ticks = o.scene_ticks;
        let ack_rate = if scene_ticks { Some(9.0) } else { o.ack_rate };
        let hold = o.hold_acks.clone();
        thread::spawn(move || {
            read(
                reader,
                writer,
                bot,
                track,
                observer,
                reader_cohort,
                ack_rate,
                (hold, capture, scene_ticks),
            )
        })
    };
    use ids::play::serverbound as sb;
    // Wait for the spawn position.
    let mut spawn = loop {
        if let Some(at) = lock(&bot.position).acknowledged {
            break at;
        }
        if control.finished() {
            bot.online.store(false, Ordering::SeqCst);
            cohort.notify_bot_change();
            lock(&writer).shutdown();
            return;
        }
        if !bot.online.load(Ordering::SeqCst) || asked.elapsed() > Duration::from_secs(60) {
            if lock(&bot.error).is_none() {
                *lock(&bot.error) = Some("no spawn position within 60 s".into());
            }
            bot.online.store(false, Ordering::SeqCst);
            cohort.notify_bot_change();
            lock(&writer).shutdown();
            return;
        }
        thread::sleep(Duration::from_millis(20));
    };
    bot.joined_after_ms.store(
        (asked.elapsed().as_millis() as u64).max(1),
        Ordering::SeqCst,
    );
    if index == 0 {
        emit_json(&stdout, &json!({ "spawn": spawn }));
    }
    if o.scene_ticks {
        bot.ready.store(true, Ordering::SeqCst);
        let _ = read_thread.join();
        return;
    }
    let send = |body: Vec<u8>| lock(&writer).send(&body).is_ok();
    let move_to = |pos: [f64; 3], flags: u8, move_tick: u64, trace: &mut BotTrace| {
        let mut at = lock(&bot.position);
        if at.pending.is_some() {
            return true;
        }
        let sent = send(
            play::Serverbound::MovePlayerPos(play::MovePlayerPos {
                x: pos[0],
                y: pos[1],
                z: pos[2],
                flags,
            })
            .encode(),
        );
        if sent {
            at.sent = pos;
            bot.moves.fetch_add(1, Ordering::Relaxed);
            trace.record_move(move_tick, pos, 0.0, 0.0, flags & 1 != 0);
        }
        sent
    };
    if !o.no_loaded {
        send(raw(sb::PLAYER_LOADED, |_| {}));
    }
    bot.deaf.store(o.no_read, Ordering::Relaxed);
    // What the costly floods need in hand (creative: the server takes the bot's word for it).
    let tool = match behaviour {
        Behaviour::FloodUse | Behaviour::Random => Some(Stack::new(STONE, 64)),
        Behaviour::FloodBook => Some(Stack::new(WRITABLE_BOOK, 1)),
        _ => None,
    };
    for &(slot, item, count) in &o.give {
        send(
            play::Serverbound::SetCreativeModeSlot(play::SetCreativeModeSlot {
                slot,
                item: Some(Stack::new(item, count)),
            })
            .encode(),
        );
    }
    if tool.is_some() {
        send(
            play::Serverbound::SetCreativeModeSlot(play::SetCreativeModeSlot {
                slot: 36,
                item: tool,
            })
            .encode(),
        );
        send(play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot: 0 }).encode());
    }
    lock(&bot.window_trace).reset(Some(chunk_of(spawn)));
    bot.ready.store(true, Ordering::SeqCst);
    let mut sequence = 0;
    let mut rounds = 0;
    let mut random = Random(o.seed ^ (index as u64).wrapping_mul(0x2545_F491_4F6C_DD1D));
    let mut schedule = ActivitySchedule::new(random.0);
    let mut pos = spawn;
    // Fight bots stay at their spawn height; the others climb to fly above the terrain.
    let mut cruise = if behaviour == Behaviour::Fight {
        spawn[1]
    } else {
        spawn[1] + o.height
    };
    let mut since_attack = ATTACK_COOLDOWN_TICKS;
    let mut crits = Crits::default();
    let mut heading = random.unit() * std::f64::consts::TAU;
    let mut explored = 0.0_f64;
    let mut target = pos;
    let (mut hotbar_deadline, mut hotbar_step) = (None, 0usize);
    let mut next = Instant::now();
    let (joined, mut tick) = (Instant::now(), 0u64);
    let mut local_trace_gen = 0u64;
    let mut trace = BotTrace::default();
    trace.reset(Some(chunk_of(pos)));
    loop {
        let trace_gen = if o.controlled {
            let Some((_, generation)) = cohort.wait_for_tick(tick, || {
                !control.finished() && bot.online.load(Ordering::SeqCst)
            }) else {
                break;
            };
            generation
        } else {
            if control.finished() || !bot.online.load(Ordering::SeqCst) {
                break;
            }
            local_trace_gen
        };
        // A teleport from the server wins over where the bot thought it was.
        if let Some(at) = lock(&bot.position).pending.take() {
            if o.rehome && ((o.controlled && tick == 0) || rehomed(pos, at)) {
                spawn = at;
                target = at;
                if behaviour != Behaviour::Fight {
                    cruise = at[1] + o.height;
                }
            }
            pos = at;
        }
        if trace_gen != local_trace_gen {
            local_trace_gen = trace_gen;
            trace.reset(Some(chunk_of(pos)));
        }
        if bot.debug.swap(false, Ordering::SeqCst) {
            send(
                play::Serverbound::DebugSubscriptionRequest(play::DebugSubscriptionRequest {
                    subscriptions: vec![0],
                })
                .encode(),
            );
        }
        if behaviour == Behaviour::Random {
            if schedule.advance(tick) {
                if schedule.activity == Activity::Travel {
                    heading = random.unit() * std::f64::consts::TAU;
                    trace.record_heading(tick, heading);
                }
                if schedule.activity == Activity::Build
                    && send(
                        play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot: 0 })
                            .encode(),
                    )
                {
                    bot.hotbar.fetch_add(1, Ordering::Relaxed);
                    trace.record_hotbar(tick, 0);
                }
            }
            bot.activity_ticks[schedule.activity as usize].fetch_add(1, Ordering::Relaxed);
        }
        let activity = schedule.activity;
        let here = ((pos[0].floor() as i32) >> 4, (pos[2].floor() as i32) >> 4);
        // The abusive client doesn't wait for its chunk, as a real client must.
        if behaviour == Behaviour::Hotbar {
            // Server time packets pace requests even during slow startup ticks.
            if let Some(time) = *lock(&bot.server_time) {
                let deadline = hotbar_deadline.get_or_insert(time + 40);
                if time >= *deadline {
                    *deadline = time + 20;
                    if hotbar_step == 3 {
                        bot.explore_complete.store(true, Ordering::Relaxed);
                        break;
                    }
                    let slot = [3, 7, 3][hotbar_step];
                    send(play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot }).encode());
                    hotbar_step += 1;
                }
            }
        } else if behaviour == Behaviour::Stand {
            // Where the server put it, on the ground.
        } else if behaviour == Behaviour::FloodMove {
            // The last of these moves goes out below, with the tick's end.
            pos[1] = cruise;
            for _ in 1..o.flood.max(1) {
                let angle = random.unit() * std::f64::consts::TAU;
                let reach = 64.0 + random.unit() * 192.0;
                pos[0] += angle.cos() * reach;
                pos[2] += angle.sin() * reach;
                if !move_to(pos, 0, tick, &mut trace) {
                    break;
                }
            }
            let angle = random.unit() * std::f64::consts::TAU;
            pos[0] += angle.cos() * 128.0;
            pos[2] += angle.sin() * 128.0;
        } else if behaviour == Behaviour::FloodChunks {
            // Up to cruising height first, then just under the server's 10 blocks a tick:
            // every tick asks for new chunks.
            if pos[1] < cruise {
                pos[1] = (pos[1] + 0.5).min(cruise);
            } else {
                pos[0] += heading.cos() * 9.9;
                pos[2] += heading.sin() * 9.9;
            }
        } else if !lock(&bot.held).contains(&here) {
            bot.waited.fetch_add(1, Ordering::Relaxed);
        } else if pos[1] < cruise && !(behaviour == Behaviour::Random && activity == Activity::Hunt)
        {
            pos[1] = (pos[1] + 0.5).min(cruise);
        } else {
            match behaviour {
                Behaviour::Idle | Behaviour::Stand | Behaviour::Hotbar => {}
                Behaviour::Random => {
                    match activity {
                        Activity::Stand => {}
                        Activity::Wander => {
                            if walk_step(&mut pos, &mut target, spawn, cruise, &mut random) {
                                trace.record_move_target(tick, target);
                            }
                        }
                        Activity::Travel => {
                            pos[0] += heading.cos() * o.explore_speed / 20.0;
                            pos[2] += heading.sin() * o.explore_speed / 20.0;
                            if let Some(back) = heading_home(pos, spawn, o.leash) {
                                heading = back;
                                trace.record_heading(tick, heading);
                            }
                        }
                        Activity::Hotbar => {
                            if tick.is_multiple_of(10) {
                                let slot = (random.unit() * 9.0) as _;
                                if send(
                                    play::Serverbound::SetCarriedItem(play::SetCarriedItem {
                                        slot,
                                    })
                                    .encode(),
                                ) {
                                    bot.hotbar.fetch_add(1, Ordering::Relaxed);
                                    trace.record_hotbar(tick, slot);
                                }
                            }
                        }
                        Activity::Hunt => {
                            let near = lock(&bot.entities)
                                .nearest(pos, false, &bots)
                                .filter(|near| distance(pos, near.1) <= HUNT_RANGE);
                            if let Some(near) = near {
                                // Down (or up) to the mob, then hit it as a fight bot does.
                                pos[1] += (near.1[1] - pos[1]).clamp(-0.5, 0.5);
                                let hit = fight_tick(
                                    &mut pos,
                                    near,
                                    &mut since_attack,
                                    ATTACK_COOLDOWN_TICKS,
                                );
                                if let Some(victim) = hit {
                                    let sent = send(
                                        play::Serverbound::Attack(play::Attack { id: victim })
                                            .encode(),
                                    ) && send(play::Serverbound::Punch(Empty).encode());
                                    if sent {
                                        bot.attacks.fetch_add(1, Ordering::Relaxed);
                                        trace.record_attack(tick, near.1);
                                    }
                                }
                            } else {
                                since_attack = since_attack.saturating_add(1);
                                if pos[1] < cruise {
                                    pos[1] = (pos[1] + 0.5).min(cruise);
                                } else if walk_step(
                                    &mut pos,
                                    &mut target,
                                    spawn,
                                    cruise,
                                    &mut random,
                                ) {
                                    trace.record_move_target(tick, target);
                                }
                            }
                        }
                        Activity::Build => {
                            if tick.is_multiple_of(4)
                                && let Some(packet) = build_packet(pos, sequence + 1, &mut random)
                            {
                                sequence += 1;
                                let (block_pos, face) = (packet.pos, packet.face);
                                // The interaction ack does not prove ownership of a block to break.
                                if send(play::Serverbound::UseItemOn(packet).encode()) {
                                    bot.placements.fetch_add(1, Ordering::Relaxed);
                                    trace.record_placement(tick, block_pos, face);
                                }
                            }
                        }
                    }
                }
                Behaviour::Walk => {
                    if walk_step(&mut pos, &mut target, spawn, cruise, &mut random) {
                        trace.record_move_target(tick, target);
                    }
                }
                Behaviour::Fight => {
                    let near = lock(&bot.entities).nearest(pos, o.pvp, &bots);
                    if let Some(near) = near {
                        let hit = if o.crits {
                            crits.tick(&mut pos, near, &mut since_attack)
                        } else {
                            fight_tick(&mut pos, near, &mut since_attack, ATTACK_COOLDOWN_TICKS)
                        };
                        if let Some(victim) = hit {
                            // The client sends the attack, then swings the arm.
                            let sent = send(
                                play::Serverbound::Attack(play::Attack { id: victim }).encode(),
                            ) && send(play::Serverbound::Punch(Empty).encode());
                            if sent {
                                bot.attacks.fetch_add(1, Ordering::Relaxed);
                                trace.record_attack(tick, near.1);
                            }
                        }
                    } else {
                        since_attack = since_attack.saturating_add(1);
                        if walk_step(&mut pos, &mut target, spawn, cruise, &mut random) {
                            trace.record_move_target(tick, target);
                        }
                    }
                }
                Behaviour::FloodMove
                | Behaviour::FloodChunks
                | Behaviour::FloodUse
                | Behaviour::FloodClick
                | Behaviour::FloodSuggest
                | Behaviour::FloodBook
                | Behaviour::FloodSign
                | Behaviour::FloodRecipe => {}
                Behaviour::FloodPackets => {
                    for i in 0..o.flood {
                        send(
                            play::Serverbound::MovePlayerRot(play::MovePlayerRot {
                                yaw: (i % 360) as f32,
                                pitch: 0.0,
                                flags: 0,
                            })
                            .encode(),
                        );
                    }
                }
                Behaviour::FloodAcks | Behaviour::Explore => {
                    if behaviour == Behaviour::FloodAcks {
                        for _ in 0..o.flood {
                            send(
                                play::Serverbound::ChunkBatchReceived(play::ChunkBatchReceived {
                                    chunks_per_tick: 64.0,
                                })
                                .encode(),
                            );
                        }
                    }
                    // Flying in creative, by default about 22 blocks a second, which keeps new
                    // chunks coming as fast as the server sends them.
                    let step = (o.explore_speed / 20.0).min(o.explore_distance - explored);
                    pos[0] += heading.cos() * step;
                    pos[2] += heading.sin() * step;
                    explored += step;
                    bot.explore_complete
                        .store(explored >= o.explore_distance, Ordering::Relaxed);
                }
            }
        }
        if let Some((at, slot, button, input)) = o.click {
            // Ticks of 50 ms: the block 3 s after joining, the click a second later.
            if tick == 60 {
                sequence += 1;
                send(
                    play::Serverbound::UseItemOn(play::UseItemOn {
                        hand: 0,
                        pos: at,
                        face: 1,
                        cursor: [0.5, 1.0, 0.5],
                        inside: false,
                        world_border: false,
                        sequence,
                    })
                    .encode(),
                );
            } else if tick == 80 {
                // The first window a player opens is 1.
                send(
                    play::Serverbound::ContainerClick(play::ContainerClick {
                        container: 1,
                        state: 0,
                        slot,
                        button,
                        input,
                        changed: Vec::new(),
                        carried: None,
                    })
                    .encode(),
                );
            }
        }
        for (at, id, body) in &o.raw {
            if *at == tick {
                send(raw(*id, |w| w.bytes(body)));
            }
        }
        // The costly floods go out wherever the bot is, chunks or not (--no-read gets none).
        for i in 0..o.flood {
            sequence += 1;
            if let Some(body) = costly(behaviour, i, sequence, pos, &mut random) {
                send(body);
            }
        }
        if joined.elapsed().as_secs_f64() >= o.attack_after
            && tick % 10 == 0
            && rounds < o.attack_rounds
        {
            let targets: Vec<i32> = lock(&bot.target).iter().filter_map(|t| t.1).collect();
            // A round counts once a target is known.
            rounds += u32::from(!targets.is_empty());
            for id in targets {
                send(play::Serverbound::Attack(play::Attack { id }).encode());
                // Minecraft.startAttack swings right after the attack.
                if !o.no_swing {
                    send(play::Serverbound::Punch(Empty).encode());
                }
                bot.attacks.fetch_add(1, Ordering::Relaxed);
            }
        }
        let on_ground = (matches!(behaviour, Behaviour::Fight | Behaviour::Stand)
            && !crits.airborne())
            || o.ground;
        let ok = move_to(pos, u8::from(on_ground), tick, &mut trace)
            && send(raw(sb::CLIENT_TICK_END, |_| {}));
        tick += 1;
        if !ok {
            *lock(&bot.error) = Some("could not send movement or tick end".into());
            bot.online.store(false, Ordering::SeqCst);
            cohort.on_bot_offline(index);
            break;
        }
        trace.record_chunk(tick, chunk_of(pos));
        *lock(&bot.window_trace) = trace.clone();
        bot.completed_tick.store(tick, Ordering::Release);
        if o.controlled {
            cohort.notify_bot_completed(tick);
        } else {
            next += Duration::from_millis(50);
            let now = Instant::now();
            if next > now {
                thread::sleep(next - now);
            } else if now - next > Duration::from_secs(1) {
                next = now;
            }
        }
    }
    // Offline first, so the reader doesn't count the closed connection as a failure.
    bot.online.store(false, Ordering::SeqCst);
    cohort.on_bot_offline(index);
    lock(&writer).shutdown();
}

fn behaviour_of(mode: &str, index: usize) -> Behaviour {
    match mode {
        "idle" => Behaviour::Idle,
        "stand" => Behaviour::Stand,
        "hotbar" => Behaviour::Hotbar,
        "walk" => Behaviour::Walk,
        "explore" => Behaviour::Explore,
        "fight" => Behaviour::Fight,
        "random" => Behaviour::Random,
        "flood-move" => Behaviour::FloodMove,
        "flood-acks" => Behaviour::FloodAcks,
        "flood-packets" => Behaviour::FloodPackets,
        "flood-chunks" => Behaviour::FloodChunks,
        "flood-use" => Behaviour::FloodUse,
        "flood-click" => Behaviour::FloodClick,
        "flood-suggest" => Behaviour::FloodSuggest,
        "flood-book" => Behaviour::FloodBook,
        "flood-sign" => Behaviour::FloodSign,
        "flood-recipe" => Behaviour::FloodRecipe,
        // mixed: of every five bots, three walk, one explores, one stands.
        _ => match index % 5 {
            0 | 2 | 4 => Behaviour::Walk,
            1 => Behaviour::Explore,
            _ => Behaviour::Idle,
        },
    }
}

fn main() {
    let o = match options() {
        Ok(o) => Arc::new(o),
        Err(e) => {
            eprintln!("sunrise-bots: {e}");
            std::process::exit(2);
        }
    };
    let start = Instant::now();
    let control = Arc::new(RunControl::default());
    control.started.store(!o.controlled, Ordering::SeqCst);
    let cohort = Arc::new(Cohort::default());
    let stdout = Arc::new(Mutex::new(()));
    let bots: Arc<Vec<Arc<Bot>>> =
        Arc::new((0..o.bots).map(|_| Arc::new(Bot::default())).collect());
    let bot_uuids: Arc<HashSet<u128>> = Arc::new(
        (0..o.bots)
            .map(|i| offline_uuid(&format!("{}{i}", o.name)))
            .collect(),
    );
    let pacer = o.controlled.then(|| {
        let (o, bots, cohort, stdout) = (o.clone(), bots.clone(), cohort.clone(), stdout.clone());
        thread::spawn(move || {
            cohort.run_pacer(
                Duration::from_millis(50),
                |target| {
                    bots.iter().all(|b| {
                        !(b.ready.load(Ordering::SeqCst) && b.online.load(Ordering::SeqCst))
                            || b.completed_tick.load(Ordering::Acquire) >= target
                    })
                },
                |req| {
                    let reset_traces = || {
                        cohort.bump_trace_gen();
                        for b in bots.iter() {
                            let pos = lock(&b.position);
                            let chunk = pos.acknowledged.map(|_| chunk_of(pos.sent));
                            lock(&b.window_trace).reset(chunk);
                        }
                    };
                    match req.kind {
                        BoundaryKind::Snapshot => {
                            if req.reset_trace {
                                reset_traces();
                            }
                            let (mut sample, _) = build_sample(&bots, &o.name, start, None, true);
                            sample["boundary"] = json!(req.bot_tick);
                            sample["bot_tick"] = json!(req.bot_tick);
                            if req.reset_trace {
                                sample["reset"] = json!(true);
                            }
                            emit_json(&stdout, &sample);
                        }
                        BoundaryKind::GameTime => {
                            // Phase A: drain every bot's own TCP connection so all <= bot_tick inputs land in <= G_drain.
                            cohort.begin_drain(bots.len());
                            for (i, bot) in bots.iter().enumerate() {
                                let name = format!("{}{i}", o.name);
                                if let Err(reason) = send_gametime_query(bot, &name) {
                                    cohort.fail_drain(reason);
                                    break;
                                }
                            }
                            let drained_game_tick = match cohort.wait_drain(Duration::from_secs(20))
                            {
                                DrainOutcome::Drained(tick) => tick,
                                DrainOutcome::Failed(reason) => {
                                    emit_boundary_error(
                                        &bots,
                                        &o.name,
                                        start,
                                        &stdout,
                                        req.bot_tick,
                                        None,
                                        &reason,
                                    );
                                    return;
                                }
                            };
                            if req.reset_trace {
                                reset_traces();
                            }
                            // Phase B: fence on Bot0 until SystemChat(G_fence > G_drain), after DebugSample(G_drain).
                            cohort.begin_fence(req.bot_tick, drained_game_tick);
                            let deadline = Instant::now() + Duration::from_secs(20);
                            let mut finished = false;
                            for _ in 0..500 {
                                let name = format!("{}0", o.name);
                                if let Err(reason) = send_gametime_query(&bots[0], &name) {
                                    cohort.fail_fence(reason);
                                }
                                match cohort.wait_fence_step(Duration::from_millis(10), deadline) {
                                    FenceStep::Done => {
                                        finished = true;
                                        break;
                                    }
                                    FenceStep::Retry => {
                                        cohort.arm_fence_retry();
                                    }
                                    FenceStep::Failed(reason) => {
                                        emit_boundary_error(
                                            &bots,
                                            &o.name,
                                            start,
                                            &stdout,
                                            req.bot_tick,
                                            Some(drained_game_tick),
                                            &reason,
                                        );
                                        finished = true;
                                        break;
                                    }
                                }
                            }
                            if !finished {
                                cohort.clear_fence();
                                emit_boundary_error(
                                    &bots,
                                    &o.name,
                                    start,
                                    &stdout,
                                    req.bot_tick,
                                    Some(drained_game_tick),
                                    "fence barrier exceeded max retry attempts",
                                );
                            }
                        }
                    }
                },
            );
        })
    });
    let launcher = {
        let (o, bots, control, cohort, stdout) = (
            o.clone(),
            bots.clone(),
            control.clone(),
            cohort.clone(),
            stdout.clone(),
        );
        thread::spawn(move || {
            let mut handles = Vec::new();
            let mut next = Instant::now();
            for (i, bot) in bots.iter().cloned().enumerate() {
                if !control.wait_for_join_slot(next) {
                    break;
                }
                let (o2, bot_control, all_bots, bot_cohort, bot_stdout) = (
                    o.clone(),
                    control.clone(),
                    bots.clone(),
                    cohort.clone(),
                    stdout.clone(),
                );
                let (behaviour, uuids) = (behaviour_of(&o.behaviour, i), bot_uuids.clone());
                handles.push(thread::spawn(move || {
                    run_bot(
                        o2,
                        i,
                        behaviour,
                        uuids,
                        all_bots,
                        bot,
                        bot_control,
                        bot_cohort,
                        bot_stdout,
                        start,
                    );
                }));
                next += Duration::from_secs_f64(o.join_every);
            }
            handles
        })
    };
    let (tx, rx) = mpsc::channel();
    let _keep_open = if o.controlled {
        let (control, cohort, launcher) =
            (control.clone(), cohort.clone(), launcher.thread().clone());
        thread::spawn(move || {
            for line in std::io::stdin().lines().map_while(Result::ok) {
                if line.trim() == "stop" || tx.send(line).is_err() {
                    break;
                }
            }
            control.stopped.store(true, Ordering::SeqCst);
            cohort.stop();
            launcher.unpark();
        });
        None
    } else {
        Some(tx)
    };
    let mut previous_chunks = 0;
    let mut next_sample = start + Duration::from_secs(1);
    loop {
        let command = rx.recv_timeout(next_sample.saturating_duration_since(Instant::now()));
        let snapshot = match command.as_deref().map(str::trim) {
            Ok("start") => {
                control.started.store(true, Ordering::SeqCst);
                cohort.run_free();
                continue;
            }
            Ok("debug") => {
                if let Some(writer) = bots[0].writer.get() {
                    let _ = lock(writer).send(
                        &play::Serverbound::DebugSubscriptionRequest(
                            play::DebugSubscriptionRequest {
                                subscriptions: vec![0],
                            },
                        )
                        .encode(),
                    );
                } else {
                    bots[0].debug.store(true, Ordering::SeqCst);
                }
                continue;
            }
            Ok("tick") => {
                cohort.schedule(None, BoundaryKind::GameTime, false);
                continue;
            }
            Ok("start-tick") => {
                control.started.store(true, Ordering::SeqCst);
                cohort.schedule(None, BoundaryKind::GameTime, true);
                continue;
            }
            Ok("reset-window") => {
                control.started.store(true, Ordering::SeqCst);
                cohort.schedule(None, BoundaryKind::Snapshot, true);
                continue;
            }
            Ok(cmd) if cmd.starts_with("run ") => {
                if let Ok(target) = cmd["run ".len()..].trim().parse::<u64>() {
                    control.started.store(true, Ordering::SeqCst);
                    cohort.schedule(Some(target), BoundaryKind::Snapshot, false);
                }
                continue;
            }
            Ok(cmd) if cmd.starts_with("run-tick ") => {
                if let Ok(target) = cmd["run-tick ".len()..].trim().parse::<u64>() {
                    control.started.store(true, Ordering::SeqCst);
                    cohort.schedule(Some(target), BoundaryKind::GameTime, false);
                }
                continue;
            }
            Ok("snapshot") => true,
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                next_sample = Instant::now() + Duration::from_secs(1);
                false
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let (sample, chunks) = build_sample(
            &bots,
            &o.name,
            start,
            (!snapshot).then_some(previous_chunks),
            snapshot,
        );
        let online = sample["online"].as_u64().unwrap_or(0) as usize;
        let failed = sample["failed"].as_u64().unwrap_or(0) as usize;
        if !o.controlled && online > 0 {
            lock(&control.until)
                .get_or_insert_with(|| Instant::now() + Duration::from_secs(o.seconds));
        }
        if !snapshot {
            previous_chunks = chunks;
        }
        emit_json(&stdout, &sample);
        if control.finished()
            || failed == o.bots
            || (!o.controlled && online == 0 && start.elapsed() > Duration::from_secs(120))
        {
            break;
        }
    }
    control.stopped.store(true, Ordering::SeqCst);
    cohort.stop();
    launcher.thread().unpark();
    if let Some(handle) = pacer {
        let _ = handle.join();
    }
    for handle in launcher.join().unwrap_or_default() {
        let _ = handle.join();
    }
    let summary = json!({
        "server": format!("{}:{}", o.host, o.port),
        "bots": o.bots,
        "behaviour": o.behaviour,
        "seed": o.seed,
        "explore_speed": o.explore_speed,
        "ack_mode": o.ack_rate.map_or("vanilla", |_| "64"),
        "pvp": o.pvp,
        "view_distance": o.view_distance,
        "seconds": o.seconds,
        "joined": bots.iter().filter(|b| b.joined_after_ms.load(Ordering::SeqCst) > 0).count(),
        "chunks": bots.iter().map(|b| b.chunks.load(Ordering::Relaxed)).sum::<u64>(),
        "resent": bots.iter().map(|b| b.resent.load(Ordering::Relaxed)).sum::<u64>(),
        "pulled_back": bots.iter().map(|b| b.pulled_back.load(Ordering::Relaxed)).sum::<u64>(),
        "waited_ticks": bots.iter().map(|b| b.waited.load(Ordering::Relaxed)).sum::<u64>(),
        "attacks": bots.iter().map(|b| b.attacks.load(Ordering::Relaxed)).sum::<u64>(),
        "bytes_in": bots.iter().map(|b| b.bytes_in()).sum::<u64>(),
        "bytes_out": bots.iter().map(|b| b.bytes_out()).sum::<u64>(),
        "join_time": join_summary(
            bots.iter()
                .map(|b| b.joined_after_ms.load(Ordering::SeqCst))
                .filter(|&ms| ms > 0)
                .collect(),
        ),
        "per_bot": bots.iter().enumerate().map(|(i, b)| json!({
            "name": format!("{}{i}", o.name),
            "behaviour": behaviour_of(&o.behaviour, i).name(),
            "joined_after_ms": b.joined_after_ms.load(Ordering::SeqCst),
            "bytes_in": b.bytes_in(),
            "bytes_out": b.bytes_out(),
            "chunks": b.chunks.load(Ordering::Relaxed),
            "unique_chunks": b.unique.load(Ordering::Relaxed),
            "resent": b.resent.load(Ordering::Relaxed),
            "forgotten": b.forgotten.load(Ordering::Relaxed),
            "pulled_back": b.pulled_back.load(Ordering::Relaxed),
            "waited_ticks": b.waited.load(Ordering::Relaxed),
            "explore_complete": b.explore_complete.load(Ordering::Relaxed),
            "error": *lock(&b.error),
            "attacks": b.attacks.load(Ordering::Relaxed),
            "health": *lock(&b.health),
        })).collect::<Vec<_>>(),
    });
    if o.report.as_deref() == Some("-") {
        println!("{summary:#}");
    } else if let Some(path) = &o.report
        && let Err(e) = std::fs::write(path, format!("{summary:#}\n"))
    {
        eprintln!("sunrise-bots: {path}: {e}");
    }
    let errors: Vec<String> = bots
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            b.error
                .lock()
                .unwrap()
                .clone()
                .map(|e| format!("{}{i}: {e}", o.name))
        })
        .collect();
    for e in errors.iter().take(10) {
        eprintln!("sunrise-bots: {e}");
    }
    std::process::exit(if errors.is_empty() { 0 } else { 1 });
}

#[cfg(test)]
mod tests {
    use super::*;
    use play::{
        AddEntity, Clientbound, MoveEntity, MoveEntityPos, RemoveEntities, SetEntityData, VecDelta,
    };

    #[test]
    fn sunrise_bot_answers_only_a_marked_query_with_an_empty_offer() {
        use sunrise_protocol::payload_negotiation::CHANNEL;
        let mut payload = configuration::CustomPayload {
            channel: CHANNEL.into(),
            data: vec![0, 1],
        };
        let answer = raw_protocol_answer(Some("sunrise"), &payload)
            .unwrap()
            .unwrap();
        assert_eq!(answer.channel, CHANNEL);
        assert_eq!(answer.data, [1, 1, 0]);
        for brand in [None, Some("vanilla")] {
            assert!(raw_protocol_answer(brand, &payload).unwrap().is_none());
        }
        payload.data = vec![1, 1, 0];
        assert!(
            raw_protocol_answer(Some("sunrise"), &payload)
                .unwrap()
                .is_none()
        );
        payload.data = vec![0, 2];
        assert!(raw_protocol_answer(Some("sunrise"), &payload).is_err());
        payload.channel = "other:plugin".into();
        assert!(
            raw_protocol_answer(Some("sunrise"), &payload)
                .unwrap()
                .is_none()
        );
        for channel in [sunrise_protocol::mod_list::CHANNEL, BLOCK_REGISTRY] {
            payload.channel = channel.into();
            payload.data = vec![3, 1, 2];
            assert_eq!(
                raw_protocol_answer(Some("sunrise"), &payload).unwrap(),
                Some(payload.clone())
            );
            for brand in [None, Some("vanilla")] {
                assert!(raw_protocol_answer(brand, &payload).unwrap().is_none());
            }
        }
    }

    fn config_payload(channel: &str, data: Vec<u8>) -> Vec<u8> {
        configuration::Clientbound::CustomPayload(configuration::CustomPayload {
            channel: channel.into(),
            data,
        })
        .encode()
    }

    fn brand_payload(brand: &str) -> Vec<u8> {
        let mut w = Writer::new();
        w.string(brand);
        config_payload("minecraft:brand", w.data)
    }

    /// Runs `configure` against a scripted server over a pipe: its brand, the payload Query and known packs
    /// come first, as `lan/conn.rs` sends them, and the test reads what the bot sends back.
    fn configuring(
        bot_brand: Option<&'static str>,
        server_brand: &str,
    ) -> (Connection, thread::JoinHandle<Result<Connection, String>>) {
        use sunrise_protocol::connection::Pipe;
        let (client, server) = Pipe::pair();
        let mut server = Connection::local(server);
        server
            .reader
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let handle = thread::spawn(move || configure(Connection::local(client), 10, bot_brand));
        server.send(&brand_payload(server_brand)).unwrap();
        server
            .send(&config_payload(
                sunrise_protocol::payload_negotiation::CHANNEL,
                sunrise_protocol::payload_negotiation::Control::Query
                    .encode()
                    .unwrap(),
            ))
            .unwrap();
        server
            .send(
                &configuration::Clientbound::SelectKnownPacks(configuration::SelectKnownPacks {
                    packs: Vec::new(),
                })
                .encode(),
            )
            .unwrap();
        (server, handle)
    }

    fn next(server: &mut Connection) -> configuration::Serverbound {
        let (id, body) = server.recv().unwrap();
        configuration::Serverbound::decode(id, &body).unwrap()
    }

    #[test]
    fn sunrise_bot_echoes_the_mod_list_before_answering_known_packs() {
        use sunrise_protocol::mod_list::{CHANNEL, Entry, Side, decode, encode};
        let (mut server, handle) = configuring(Some("sunrise"), "sunrise");
        assert!(matches!(
            next(&mut server),
            configuration::Serverbound::ClientInformation(_)
        ));
        assert!(
            matches!(next(&mut server), configuration::Serverbound::CustomPayload(p) if p.channel == "minecraft:brand")
        );
        let configuration::Serverbound::CustomPayload(offer) = next(&mut server) else {
            panic!("the payload Query is answered with an Offer");
        };
        assert_eq!(
            offer.channel,
            sunrise_protocol::payload_negotiation::CHANNEL
        );
        assert_eq!(offer.data, [1, 1, 0]);
        let list = encode(&[Entry {
            id: "ruby".into(),
            version: "1.0".into(),
            side: Side::Both,
            runtime: None,
        }]);
        server.send(&config_payload(CHANNEL, list.clone())).unwrap();
        let configuration::Serverbound::CustomPayload(echo) = next(&mut server) else {
            panic!("the mod list comes before the known packs answer");
        };
        assert_eq!((echo.channel.as_str(), &echo.data), (CHANNEL, &list));
        assert_eq!(decode(&echo.data).unwrap().len(), 1);
        assert!(matches!(
            next(&mut server),
            configuration::Serverbound::SelectKnownPacks(_)
        ));
        let digest = vec![7; 32];
        server
            .send(&config_payload(BLOCK_REGISTRY, digest.clone()))
            .unwrap();
        let configuration::Serverbound::CustomPayload(echo) = next(&mut server) else {
            panic!("the content digest is echoed");
        };
        assert_eq!(
            (echo.channel.as_str(), &echo.data),
            (BLOCK_REGISTRY, &digest)
        );
        server
            .send(&configuration::Clientbound::FinishConfiguration(Empty).encode())
            .unwrap();
        assert!(matches!(
            next(&mut server),
            configuration::Serverbound::FinishConfiguration(_)
        ));
        handle.join().unwrap().unwrap();
    }

    #[test]
    fn known_packs_are_not_held_unless_both_sides_are_sunrise() {
        for (bot_brand, server_brand) in [
            (Some("sunrise"), "vanilla"),
            (Some("vanilla"), "sunrise"),
            (None, "sunrise"),
        ] {
            let (mut server, handle) = configuring(bot_brand, server_brand);
            let sent = loop {
                match next(&mut server) {
                    configuration::Serverbound::ClientInformation(_) => {}
                    configuration::Serverbound::CustomPayload(p)
                        if p.channel == "minecraft:brand"
                            || p.channel == sunrise_protocol::payload_negotiation::CHANNEL => {}
                    other => break other,
                }
            };
            assert!(matches!(
                sent,
                configuration::Serverbound::SelectKnownPacks(_)
            ));
            server.writer.shutdown();
            assert!(handle.join().unwrap().is_err());
        }
    }

    /// Exercise the production reader over framed connections. Pings are barriers
    /// so extra ACKs are observable without sleeps or timing guesses.
    fn check_chunk_acks(ack_rate: Option<f32>) {
        use sunrise_protocol::connection::Pipe;
        let (client, server) = Pipe::pair();
        let (reader, writer) = Connection::local(client).split();
        let mut server = Connection::local(server);
        server
            .reader
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let bot = Arc::new(Bot::default());
        bot.online.store(true, Ordering::SeqCst);
        let handle = thread::spawn(move || {
            read(
                reader,
                Arc::new(Mutex::new(writer)),
                bot,
                false,
                None,
                None,
                ack_rate,
                (None, None, false),
            )
        });
        for (nonce, size) in [0, 1, 5].into_iter().enumerate() {
            server
                .send(&raw(ids::play::clientbound::CHUNK_BATCH_START, |_| {}))
                .unwrap();
            server
                .send(&raw(ids::play::clientbound::PING, |w| w.i32(nonce as i32)))
                .unwrap();
            let (id, body) = server.recv().unwrap();
            assert_eq!(
                id,
                ids::play::serverbound::PONG,
                "batch start must not send an ACK"
            );
            assert_eq!(Reader::new(&body).i32().unwrap(), nonce as i32);
            server
                .send(&raw(ids::play::clientbound::CHUNK_BATCH_FINISHED, |w| {
                    w.varint(size)
                }))
                .unwrap();
            server
                .send(&raw(ids::play::clientbound::PING, |w| w.i32(nonce as i32)))
                .unwrap();
            let (id, body) = server.recv().unwrap();
            assert_eq!(id, ids::play::serverbound::CHUNK_BATCH_RECEIVED);
            let rate = Reader::new(&body).f32().unwrap();
            if let Some(fixed) = ack_rate {
                assert_eq!(rate, fixed);
            } else if size == 0 {
                assert_eq!(rate, 3.5, "vanilla initial rate must remain the default");
            } else {
                assert!(rate.is_finite() && rate > 0.0);
            }
            let (id, body) = server.recv().unwrap();
            assert_eq!(
                id,
                ids::play::serverbound::PONG,
                "exactly one ACK per finished batch"
            );
            assert_eq!(Reader::new(&body).i32().unwrap(), nonce as i32);
        }
        server.writer.shutdown();
        handle.join().unwrap();
    }

    #[test]
    fn fixed_64_ack_is_sent_once_per_finished_batch() {
        check_chunk_acks(Some(64.0));
    }

    #[test]
    fn vanilla_acks_remain_once_per_finished_batch() {
        check_chunk_acks(None);
    }

    fn feed(entities: &mut Entities, packet: &Clientbound) {
        let bytes = packet.encode();
        let mut r = Reader::new(&bytes);
        let id = r.varint().unwrap();
        entities.update(id, &bytes[bytes.len() - r.remaining()..]);
    }

    fn add(id: i32, uuid: u128, pos: [f64; 3]) -> Clientbound {
        Clientbound::AddEntity(AddEntity {
            id,
            uuid,
            kind: 1,
            position: pos,
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        })
    }

    fn health(id: i32, health: f32) -> Clientbound {
        Clientbound::SetEntityData(SetEntityData {
            id,
            values: vec![(HEALTH_DATA, 3, entity_data::Value::Float(health))],
        })
    }

    /// `--attack`: a UUID names that entity, anything else a player.
    #[test]
    fn attack_targets_a_uuid_or_a_player() {
        assert_eq!(target_uuid("00000000-0000-0000-0000-00000000000a"), 10);
        assert_eq!(
            target_uuid("0000000a-0000-0001-0000-000000000002"),
            0x0000000a_0000_0001_0000_000000000002
        );
        assert_eq!(target_uuid("V0"), offline_uuid("V0"));
        // A name of 32 hex digits is a name: a UUID is written with dashes.
        let name = "0123456789abcdef0123456789abcdef";
        assert_eq!(target_uuid(name), offline_uuid(name));
    }

    #[test]
    fn tracks_living_entities_only() {
        let mut e = Entities::default();
        feed(&mut e, &add(1, 10, [3.0, 64.0, 0.0]));
        feed(&mut e, &add(2, 11, [5.0, 64.0, 0.0]));
        feed(&mut e, &health(2, 20.0));
        // Entity 1 never sent a health (an item, an arrow), so it is no target.
        assert_eq!(
            e.nearest([0.0, 64.0, 0.0], true, &HashSet::new()),
            Some((2, [5.0, 64.0, 0.0]))
        );
        feed(&mut e, &health(2, 0.0));
        assert_eq!(e.nearest([0.0, 64.0, 0.0], true, &HashSet::new()), None);
        feed(&mut e, &health(2, 4.0));
        feed(
            &mut e,
            &Clientbound::RemoveEntities(RemoveEntities { ids: vec![2] }),
        );
        assert_eq!(e.nearest([0.0, 64.0, 0.0], true, &HashSet::new()), None);
    }

    #[test]
    fn moves_follow_the_deltas() {
        let mut e = Entities::default();
        feed(&mut e, &add(7, 1, [0.0, 64.0, 0.0]));
        feed(&mut e, &health(7, 20.0));
        feed(
            &mut e,
            &Clientbound::MoveEntityPos(MoveEntityPos(MoveEntity {
                id: 7,
                delta: Some(VecDelta::Linear([4096, 0, -8192])),
                rotation: None,
                on_ground: true,
            })),
        );
        assert_eq!(e.0[&7].pos, [1.0, 64.0, -2.0]);
    }

    #[test]
    fn pvp_false_spares_the_bots_and_ties_go_to_the_lowest_id() {
        let mut e = Entities::default();
        feed(&mut e, &add(9, 100, [2.0, 64.0, 0.0]));
        feed(&mut e, &add(4, 101, [-2.0, 64.0, 0.0]));
        feed(&mut e, &add(5, 102, [0.0, 64.0, 6.0]));
        for id in [9, 4, 5] {
            feed(&mut e, &health(id, 20.0));
        }
        let bots = HashSet::from([100, 101]);
        let from = [0.0, 64.0, 0.0];
        assert_eq!(e.nearest(from, true, &bots).map(|t| t.0), Some(4));
        assert_eq!(e.nearest(from, false, &bots).map(|t| t.0), Some(5));
    }

    #[test]
    fn attacks_at_the_vanilla_cooldown() {
        let mut pos = [0.0, 64.0, 0.0];
        let target = (3, [1.0, 64.0, 0.0]);
        let mut since = ATTACK_COOLDOWN_TICKS;
        let hits: Vec<u32> = (0..40)
            .filter_map(|tick| {
                fight_tick(&mut pos, target, &mut since, ATTACK_COOLDOWN_TICKS).map(|_| tick)
            })
            .collect();
        assert_eq!(hits[0], 0, "a bot in reach strikes at once");
        assert!(
            hits.windows(2)
                .all(|w| w[1] - w[0] == ATTACK_COOLDOWN_TICKS)
        );
        assert_eq!(hits.len(), 8);
    }

    #[test]
    fn walks_into_reach_before_striking() {
        let mut pos = [0.0, 64.0, 0.0];
        let target = (3, [10.0, 64.0, 0.0]);
        let mut since = ATTACK_COOLDOWN_TICKS;
        let mut first = None;
        for tick in 0..100 {
            if fight_tick(&mut pos, target, &mut since, ATTACK_COOLDOWN_TICKS).is_some() {
                first = Some(tick);
                break;
            }
        }
        assert!(first.is_some_and(|t| t > 30));
        assert!((target.1[0] - pos[0]).abs() <= ATTACK_REACH);
        assert!(pos[0] < 10.0 - CLOSE_IN + 1e-9);
    }

    #[test]
    fn crits_alternate_a_falling_swing_and_a_grounded_one() {
        let mut pos = [0.0, 64.0, 0.0];
        let target = (3, [1.0, 64.0, 0.0]);
        let (mut since, mut crits) = (SWORD_COOLDOWN_TICKS, Crits::default());
        let mut last_y = pos[1];
        let mut hits = Vec::new();
        for tick in 0..120u32 {
            let hit = crits.tick(&mut pos, target, &mut since);
            if hit.is_some() {
                hits.push((tick, crits_state(pos[1], last_y)));
            }
            last_y = pos[1];
        }
        assert!(hits.len() >= 6, "{hits:?}");
        for (i, w) in hits.windows(2).enumerate() {
            assert!(
                w[1].0 - w[0].0 >= SWORD_COOLDOWN_TICKS,
                "full strength each time: {hits:?}"
            );
            assert_ne!(w[0].1, w[1].1, "swing {i} and the next alternate: {hits:?}");
        }
        // A crit lands in the air, on the way down; a sweep from the ground.
        assert!(hits.iter().any(|h| h.1 == "falling") && hits.iter().any(|h| h.1 == "ground"));
        assert!(pos[1] >= 64.0);
    }

    fn crits_state(y: f64, before: f64) -> &'static str {
        if y == 64.0 {
            "ground"
        } else if y < before {
            "falling"
        } else {
            "rising"
        }
    }

    #[test]
    fn percentiles_use_nearest_rank() {
        assert_eq!(percentile(&[], 50), 0);
        assert_eq!(percentile(&[7], 99), 7);
        let v: Vec<u64> = (1..=100).collect();
        assert_eq!(percentile(&v, 50), 50);
        assert_eq!(percentile(&v, 99), 99);
        assert_eq!(percentile(&[10, 20, 30, 40], 50), 20);
    }

    #[test]
    fn join_summary_sorts_and_reports_max() {
        let s = join_summary(vec![300, 100, 200]);
        assert_eq!(s["count"], 3);
        assert_eq!(s["p50_ms"], 200);
        assert_eq!(s["p99_ms"], 300);
        assert_eq!(s["max_ms"], 300);
        assert_eq!(join_summary(vec![])["count"], 0);
    }

    #[test]
    fn bot_bytes_come_from_the_connection_counters() {
        let bot = Bot::default();
        assert_eq!((bot.bytes_in(), bot.bytes_out()), (0, 0));
        let counters = Arc::new(Counters::default());
        counters.bytes_in.store(1234, Ordering::Relaxed);
        counters.bytes_out.store(56, Ordering::Relaxed);
        let _ = bot.counters.set(counters);
        assert_eq!((bot.bytes_in(), bot.bytes_out()), (1234, 56));
    }

    #[test]
    fn a_far_teleport_is_a_new_home_and_a_pull_back_is_not() {
        let at = [10.0, 80.0, 10.0];
        assert!(rehomed(at, [4000.0, 320.0, -2500.0]));
        // The second step of a spread: straight down onto the ground.
        assert!(rehomed([4000.0, 320.0, -2500.0], [4000.0, 71.0, -2500.0]));
        // "Moved too quickly": back to a spot a few blocks away.
        assert!(!rehomed(at, [14.0, 80.0, 7.0]));
    }

    #[test]
    fn a_bot_past_its_leash_heads_home() {
        let home = [100.0, 70.0, -40.0];
        assert_eq!(heading_home([150.0, 94.0, -40.0], home, 96.0), None);
        assert_eq!(
            heading_home([150.0, 94.0, -40.0], home, f64::INFINITY),
            None
        );
        let back = heading_home([300.0, 94.0, -40.0], home, 96.0).unwrap();
        // Due west: home is at a smaller x and the same z.
        assert!((back.cos() + 1.0).abs() < 1e-9 && back.sin().abs() < 1e-9);
    }

    #[test]
    fn stop_cancels_the_next_join_slot() {
        let control = Arc::new(RunControl::default());
        let waiting = control.clone();
        let (ready, receive) = mpsc::channel();
        let launcher = thread::spawn(move || {
            assert!(waiting.wait_for_join_slot(Instant::now()));
            ready.send(()).unwrap();
            waiting.wait_for_join_slot(Instant::now() + Duration::from_secs(1))
        });
        receive.recv().unwrap();
        control.stopped.store(true, Ordering::SeqCst);
        launcher.thread().unpark();
        assert!(!launcher.join().unwrap());
    }

    #[test]
    fn relative_teleport_uses_last_sent_location_with_an_empty_mailbox() {
        let mut position = Position {
            sent: [1825.5, 320.0, -4833.5],
            acknowledged: Some([1824.5, 320.0, -4833.5]),
            pending: Some([1824.5, 320.0, -4833.5]),
        };
        position.pending.take();
        assert_eq!(
            position.resolve([0.0, -257.0, 0.0], 7),
            [1825.5, 63.0, -4833.5]
        );
        assert_eq!(
            position.resolve([20.0, 70.0, -10.0], 0),
            [20.0, 70.0, -10.0]
        );
    }

    #[test]
    fn random_activity_transitions_ignore_movement_draws_and_blocked_ticks() {
        let (mut normal, mut blocked) =
            (ActivitySchedule::new(12345), ActivitySchedule::new(12345));
        let mut movement = Random(12345);
        let mut transitions = Vec::new();
        for tick in 0..2_000 {
            if normal.advance(tick) {
                transitions.push(tick);
            }
            blocked.advance(tick);
            assert_eq!(normal.activity, blocked.activity);
            assert_eq!(normal.until, blocked.until);
            if tick % 3 == 0 {
                movement.next();
            }
        }
        assert!(transitions.len() > 5);
        assert!(
            transitions
                .windows(2)
                .all(|w| (80..320).contains(&(w[1] - w[0])))
        );
    }

    #[test]
    fn building_only_attempts_placement_at_safe_coordinates() {
        let mut random = Random(12345);
        for axis in 0..3 {
            let mut position = [0.0, 72.0, 0.0];
            position[axis] = f64::from(i32::MAX);
            assert!(build_packet(position, 1, &mut random).is_none());
        }
        let packet = build_packet([-150.5, 71.0, 130.5], 7, &mut random).unwrap();
        assert!((-154..=-148).contains(&packet.pos[0]));
        assert!((68..=70).contains(&packet.pos[1]));
        assert!((127..=133).contains(&packet.pos[2]));
        assert_eq!(packet.sequence, 7);
    }

    #[test]
    fn random_bots_do_every_activity_and_repeat_for_a_seed() {
        let picks = |seed| {
            let mut random = Random(seed);
            (0..400)
                .map(|_| Activity::pick(&mut random))
                .collect::<Vec<_>>()
        };
        let first = picks(12345);
        assert_eq!(first, picks(12345));
        assert_ne!(first, picks(12346));
        for activity in [
            Activity::Wander,
            Activity::Travel,
            Activity::Stand,
            Activity::Hotbar,
            Activity::Hunt,
            Activity::Build,
        ] {
            assert!(first.iter().any(|p| p.0 == activity), "{activity:?}");
        }
        assert!(first.iter().all(|p| (80..320).contains(&p.1)));
        assert_eq!(behaviour_of("random", 3), Behaviour::Random);
    }

    #[test]
    fn snapshot_includes_per_bot_counters_and_traces_matching_totals() {
        let bots = vec![Arc::new(Bot::default()), Arc::new(Bot::default())];
        for (i, bot) in bots.iter().enumerate() {
            bot.ready.store(true, Ordering::SeqCst);
            bot.online.store(true, Ordering::SeqCst);
            bot.completed_tick.store(20, Ordering::Release);
            bot.moves.store(10 + i as u64 * 5, Ordering::Relaxed);
            bot.placements.store(2 + i as u64, Ordering::Relaxed);
            bot.activity_ticks[Activity::Build as usize].store(8, Ordering::Relaxed);
            let mut trace = BotTrace::default();
            trace.reset(Some([i as i32, -(i as i32)]));
            trace.record_move(1, [i as f64 + 0.25, 70.0, 0.0], 0.0, 0.0, false);
            trace.record_chunk(5, [i as i32 + 1, -(i as i32)]);
            trace.record_placement(4, [i as i32 * 10, 70, 5], 1);
            *lock(&bot.window_trace) = trace;
        }
        let (sample, _) = build_sample(&bots, "Bot", Instant::now(), None, true);
        assert_eq!(sample["snapshot"], true);
        assert_eq!(sample["bot_ticks"], 40);
        assert_eq!(sample["moves"], 25);
        let per_bot = sample["per_bot"].as_array().unwrap();
        assert_eq!(per_bot.len(), 2);
        assert_eq!(per_bot[0]["name"], "Bot0");
        assert_eq!(per_bot[1]["name"], "Bot1");
        assert_eq!(per_bot[0]["moves"], 10);
        assert_eq!(per_bot[1]["moves"], 15);
        assert_eq!(per_bot[0]["start_chunk"], json!([0, 0]));
        assert_eq!(per_bot[0]["end_chunk"], json!([1, 0]));
        assert_eq!(per_bot[0]["chunk_transitions"], 1);
        assert_ne!(per_bot[0]["chunks_digest"], per_bot[1]["chunks_digest"]);
        assert_ne!(per_bot[0]["moves_digest"], per_bot[1]["moves_digest"]);
        assert_ne!(per_bot[0]["targets_digest"], per_bot[1]["targets_digest"]);
    }

    #[test]
    fn multi_bot_drain_and_observer_fence_over_pipes() {
        use sunrise_protocol::connection::Pipe;
        fn gametime_chat(tick: i64) -> Vec<u8> {
            play::Clientbound::SystemChat(play::SystemChat {
                content: sunrise_core::nbt::Tag::compound([
                    (
                        "translate",
                        sunrise_core::nbt::Tag::String("commands.time.query.gametime".into()),
                    ),
                    (
                        "with",
                        sunrise_core::nbt::Tag::List(vec![sunrise_core::nbt::Tag::String(
                            tick.to_string().as_str().into(),
                        )]),
                    ),
                ]),
                overlay: false,
            })
            .encode()
        }

        let cohort = Arc::new(Cohort::default());
        let bots = Arc::new(vec![Arc::new(Bot::default()), Arc::new(Bot::default())]);
        let stdout = Arc::new(Mutex::new(()));
        let mut servers = Vec::new();
        let mut handles = Vec::new();
        for (i, bot) in bots.iter().enumerate() {
            bot.online.store(true, Ordering::SeqCst);
            let (client, server) = Pipe::pair();
            let (reader, writer) = Connection::local(client).split();
            let server = Connection::local(server);
            let observer = (i == 0).then(|| ObserverContext {
                bots: bots.clone(),
                cohort: cohort.clone(),
                stdout: stdout.clone(),
                start: Instant::now(),
                name_prefix: "Bot".into(),
            });
            let reader_cohort = (i, cohort.clone());
            let bot = bot.clone();
            handles.push(thread::spawn(move || {
                read(
                    reader,
                    Arc::new(Mutex::new(writer)),
                    bot,
                    false,
                    observer,
                    Some(reader_cohort),
                    None,
                    (None, None, false),
                )
            }));
            servers.push(server);
        }
        // Phase A: drain across both connections; max tick is 4202.
        cohort.begin_drain(2);
        servers[0].send(&gametime_chat(4200)).unwrap();
        servers[1].send(&gametime_chat(4202)).unwrap();
        assert_eq!(
            cohort.wait_drain(Duration::from_secs(2)),
            DrainOutcome::Drained(4202)
        );
        // Phase B: first probe lands on 4202 -> retry, second probe on 4203 -> Done.
        cohort.begin_fence(1200, 4202);
        servers[0].send(&gametime_chat(4202)).unwrap();
        assert_eq!(
            cohort.wait_fence_step(
                Duration::from_millis(5),
                Instant::now() + Duration::from_secs(2),
            ),
            FenceStep::Retry
        );
        cohort.arm_fence_retry();
        servers[0].send(&gametime_chat(4203)).unwrap();
        assert_eq!(
            cohort.wait_fence_step(
                Duration::from_millis(5),
                Instant::now() + Duration::from_secs(2),
            ),
            FenceStep::Done
        );
        // Disconnect while fence is armed fails cleanly without deadlock.
        cohort.begin_fence(2400, 4203);
        for server in &mut servers {
            server.writer.shutdown();
        }
        assert!(matches!(
            cohort.wait_fence_step(
                Duration::from_millis(5),
                Instant::now() + Duration::from_secs(2),
            ),
            FenceStep::Failed(msg) if msg.contains("observer disconnected")
        ));
        for handle in handles {
            handle.join().unwrap();
        }
    }
}
