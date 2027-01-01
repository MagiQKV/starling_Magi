//! `/build <描述>`: DeepSeek writes Minecraft commands and the client runs them.
//!
//! The model never acts through the mod API: it answers with a JSON array whose items are
//! `/fill` and `/setblock` lines, or command blocks (`{"pos":[x,y,z],"kind":"impulse|repeating|chain","command":"..."}`)
//! written through the command block packet, which the chat's length limit does not bound.
//! Commands are sent as the player's own, so the server decides what is legal. Single player needs
//! cheats on; on a server, you need to be op.

use super::deepseek::{Attachment, Config, batch_size, clip, read_config, request, take_attachments, tick_gap};
use sunrise_game_data::text::{GRAY, RED, WHITE, YELLOW};
use sunrise_protocol::packets::play::{self, Serverbound as S};
use sunrise_gameplay_common::game::GameGameExt1 as _;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Mutex, OnceLock,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

/// The commands a plan may use: the batch builders, nothing that touches player data.
const ALLOWED: [&str; 2] = ["fill ", "setblock "];
/// How many items one plan may hold.
const MAX_COMMANDS: usize = 3000;


/// What one item of a plan does: a chat command, or a command block filled through its packet.
enum Step {
    Command(String),
    Block(BlockWrite),
    /// A precise shape the client generates itself (a `fill` cannot draw a ball).
    Shape(ShapeWrite),
}

/// A shape to generate: a sphere, a cylinder or a pyramid, from the model's parameters.
struct ShapeWrite {
    /// "sphere", "cylinder" or "pyramid".
    kind: String,
    pos: [i32; 3],
    /// Sphere and cylinder radius, pyramid's half base; 1..=48.
    radius: i32,
    /// Cylinder height, pyramid height; 1..=96.
    height: i32,
    block: String,
    /// A sphere or cylinder's shell only.
    hollow: bool,
}

/// How many chat commands one shape may generate.
const MAX_SHAPE_COMMANDS: usize = 4000;

/// A command block to place and fill: where it goes, which block, and its command text.
struct BlockWrite {
    pos: [i32; 3],
    /// `minecraft:command_block`, `repeating_command_block` or `chain_command_block`.
    block: &'static str,
    /// The `Mode` ordinal the packet carries: Sequence 0, Auto 1, Redstone 2.
    mode: i32,
    /// Whether a repeating block runs itself (`auto`).
    auto: bool,
    /// The command, without a leading slash; the chat's 256-character limit does not reach it.
    command: String,
}

/// The model's answer: the steps, or why there are none.
struct Plan {
    steps: Vec<Step>,
    note: String,
}

/// What the game thread and the worker thread share.
struct Build {
    sender: Sender<Plan>,
    receiver: Receiver<Plan>,
    /// The steps still to send.
    queue: VecDeque<Step>,
    /// A plan is being written.
    pending: bool,
    /// The tick from which the next step may go.
    wait_until: u64,
    /// How many steps the current plan held.
    total: usize,
    /// Steps dropped because their height is outside this world.
    skipped: usize,
    /// What the current request asked for (kept for the next request's context).
    description: String,
    /// Where the player stood when the current request was made.
    anchor: [i32; 3],
}

static BUILD: OnceLock<Mutex<Build>> = OnceLock::new();

/// The shared build state, made on first use so no `Game` field has to hold it.
fn build() -> &'static Mutex<Build> {
    BUILD.get_or_init(|| {
        let (sender, receiver) = mpsc::channel();
        Mutex::new(Build {
            sender,
            receiver,
            queue: VecDeque::new(),
            pending: false,
            wait_until: 0,
            total: 0,
            skipped: 0,
            description: String::new(),
            anchor: [0, 0, 0],
        })
    })
}

/// Whether this build turned the game's `sendCommandFeedback` off (so it must be put back).
static FEEDBACK_OFF: OnceLock<Mutex<bool>> = OnceLock::new();

fn feedback_off() -> &'static Mutex<bool> {
    FEEDBACK_OFF.get_or_init(|| Mutex::new(false))
}

/// Until when a build's own command success feedback is kept out of the chat.
static QUIET_UNTIL: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();

fn quiet_until() -> &'static Mutex<Option<Instant>> {
    QUIET_UNTIL.get_or_init(|| Mutex::new(None))
}

/// Keeps a build command out of the chat: while the gap timer runs, the server's success
/// feedback ("已成功填充…", "已更改位于…") is not shown, so a plan of hundreds of commands does
/// not flood the chat. Errors (a refused command) are not matched and still show.
pub(super) fn silent_feedback(plain: &str) -> bool {
    let quiet = quiet_until()
        .lock()
        .unwrap()
        .is_some_and(|until| Instant::now() < until);
    if !quiet {
        return false;
    }
    let text = plain.trim();
    [
        "已成功填充",
        "已更改位于",
        "Successfully filled",
        "Changed the block at",
        "已将游戏规则",
        "Gamerule ",
    ]
    .iter()
    .any(|prefix| text.starts_with(prefix))
}

/// The direction a yaw looks along, as the prompt says it (0 is south, 90 is west).
fn facing_word(yaw: f32) -> &'static str {
    let yaw = yaw.rem_euclid(360.0);
    if yaw < 45.0 || yaw >= 315.0 {
        "南（+Z）"
    } else if yaw < 135.0 {
        "西（-X）"
    } else if yaw < 225.0 {
        "北（-Z）"
    } else {
        "东（+X）"
    }
}

/// One earlier `/build`: what was asked, where the player stood, and its commands (up to a cap),
/// so a follow-up can refer to it.
struct Built {
    description: String,
    anchor: [i32; 3],
    count: usize,
    commands: Vec<String>,
}

/// How many earlier builds stay in the context.
const BUILD_HISTORY: usize = 3;
/// How many command lines per earlier build go into the context.
const BUILT_LINES: usize = 150;

static PAST: OnceLock<Mutex<VecDeque<Built>>> = OnceLock::new();

fn past() -> &'static Mutex<VecDeque<Built>> {
    PAST.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// A step as a chat line (a command block's command included), for a follow-up's context.
fn step_line(step: &Step) -> String {
    match step {
        Step::Command(command) => format!("/{command}"),
        Step::Block(write) => format!(
            "/setblock {} {} {} {} … 写入命令方块: {}",
            write.pos[0],
            write.pos[1],
            write.pos[2],
            write.block,
            clip(&write.command, 200)
        ),
        Step::Shape(_) => String::new(),
    }
}

/// Keeps this build for the next request's context.
fn remember_build(description: &str, anchor: [i32; 3], count: usize, steps: &VecDeque<Step>) {
    let commands: Vec<String> = steps
        .iter()
        .map(step_line)
        .filter(|line| !line.is_empty())
        .take(BUILT_LINES)
        .collect();
    let mut past = past().lock().unwrap();
    past.push_back(Built {
        description: description.to_string(),
        anchor,
        count,
        commands,
    });
    while past.len() > BUILD_HISTORY {
        past.pop_front();
    }
}

/// The earlier builds as prompt text (empty when there are none).
fn past_text() -> String {
    let past = past().lock().unwrap();
    if past.is_empty() {
        return String::new();
    }
    let mut text = String::from("之前的施工（最近的在后，坐标是你当时站的地方）：\n");
    for (i, entry) in past.iter().enumerate() {
        text.push_str(&format!(
            "{}. 需求：{}（你在 x={} y={} z={}，共 {} 条命令）\n",
            i + 1,
            clip(&entry.description, 160),
            entry.anchor[0],
            entry.anchor[1],
            entry.anchor[2],
            entry.count
        ));
        for line in &entry.commands {
            text.push_str("   ");
            text.push_str(line);
            text.push('\n');
        }
        if entry.count > entry.commands.len() {
            text.push_str("   …（其余命令省略）\n");
        }
    }
    text
}

/// Forgets the earlier builds (a world is left or joined).
pub(super) fn forget_builds() {
    past().lock().unwrap().clear();
}

/// The recent builds as a short note for /ai (empty when there are none).
pub(super) fn past_summary() -> String {
    let past = past().lock().unwrap();
    if past.is_empty() {
        return String::new();
    }
    let mut text = String::from("你最近用 /build 建过：");
    for (i, entry) in past.iter().enumerate() {
        text.push_str(&format!(
            "{}. {}（{} 条命令，玩家在 x={} y={} z={}）；",
            i + 1,
            clip(&entry.description, 100),
            entry.count,
            entry.anchor[0],
            entry.anchor[1],
            entry.anchor[2]
        ));
    }
    text
}

/// The instruction the model answers.
fn prompt(
    description: &str,
    at: [f64; 3],
    facing: &str,
    bounds: (i32, i32),
    flat: bool,
    past: &str,
    scan: &str,
) -> String {
    format!(
        "你在玩《我的世界》。玩家站在 x={:.1}, y={:.1}, z={:.1}，面朝{facing}。\n\
         这个世界的高度是 y={min} 到 y={max}（共 {span} 格），所有坐标必须落在这个范围里，否则命令会报“超出此世界”。{situation}\n\
         {scan}\
         需求：{description}\n\
         {past}\
         若这次是在改上面建过的东西（换颜色、加高、开窗…），请沿用上面的坐标，只输出需要改动的命令；若是全新的，就按你的判断给完整命令。\n\
         只输出一个 JSON 数组，不要解释、不要 Markdown 代码块。数组元素可以是三种：\n\
         1. 命令字符串，只能用 /fill 和 /setblock；\n\
         2. 命令方块对象，形如 {{\"pos\":[x,y,z],\"kind\":\"impulse|repeating|chain\",\
         \"command\":\"要写入的命令，不带斜杠\"}}，用来把长命令写进命令方块，长度不受聊天限制；\n\
         3. 精确形状对象（球、圆柱、金字塔由客户端精确生成，fill 画不出球）：\
         {{\"shape\":\"sphere|cylinder|pyramid\",\"pos\":[x,y,z],\"radius\":5,\
         \"block\":\"minecraft:stone\",\"hollow\":false}}，cylinder 和 pyramid 的 pos 是底面中心，\
         圆柱和金字塔用 height（高度）；radius 最大 64，height 最大 128；hollow 表示只要外壳。\n\
         规则：坐标取整数；水平方向不限（但请建在玩家附近，区块未加载时会失败）；高度从你的 y={base} 一直往上到世界最高 y={max}（不能低于你脚下的 y）；每条 fill 的跨度不超过 16 格；\
         方块 id 用合法的 minecraft: 前缀，例如 minecraft:oak_planks。最多 {MAX_COMMANDS} 个元素。\n\
         物品数据用 26.3 的物品组件写法，例如 \
         give @p minecraft:shulker_box[container=[{{slot:0,item:{{id:\"minecraft:gold_nugget\",count:64}}}}]]；\
         不要用 BlockEntityTag / Items 这种旧格式（会报错）。\n\
         示例：[\"/fill 100 64 -20 104 64 -24 minecraft:oak_planks\", \
         {{\"pos\":[102,64,-22],\"kind\":\"impulse\",\"command\":\"give @p minecraft:stick\"}},\
         {{\"shape\":\"sphere\",\"pos\":[100,66,-20],\"radius\":5,\"block\":\"minecraft:glass\"}}]",
        at[0], at[1], at[2],
        past = past,
        scan = scan,
        min = bounds.0,
        max = bounds.1,
        span = bounds.1 - bounds.0 + 1,
        base = at[1].floor() as i32,
        situation = if flat {
            "这是超平坦世界：地面平坦，地下没有自然洞穴和矿脉。"
        } else {
            "这是正常世界：地面有起伏，建筑可能被地形挡住。"
        }
    )
}

/// One line of the answer, when it is a command this client may run.
fn allowed_line(raw: &str) -> Option<String> {
    let command = raw.trim().trim_start_matches('/').trim();
    if command.len() > 32_000 {
        return None;
    }
    if !ALLOWED.iter().any(|prefix| command.starts_with(*prefix)) {
        return None;
    }
    Some(command.to_string())
}

/// One command block object of the answer.
fn parse_block(value: &serde_json::Value) -> Option<BlockWrite> {
    let pos = value.get("pos")?.as_array()?;
    if pos.len() != 3 {
        return None;
    }
    let pos = [
        pos[0].as_i64()? as i32,
        pos[1].as_i64()? as i32,
        pos[2].as_i64()? as i32,
    ];
    // The command text: `/` is optional, and the command block's own limit is 32500 characters.
    let command = value
        .get("command")?
        .as_str()?
        .trim()
        .trim_start_matches('/')
        .trim()
        .to_string();
    if command.is_empty() || command.len() > 32_500 {
        return None;
    }
    let (block, mode, auto) = match value.get("kind").and_then(|k| k.as_str()) {
        Some("repeating") => ("minecraft:repeating_command_block", 1, true),
        Some("chain") => ("minecraft:chain_command_block", 0, false),
        _ => ("minecraft:command_block", 2, false),
    };
    Some(BlockWrite {
        pos,
        block,
        mode,
        auto,
        command,
    })
}

/// A reply with the control characters inside its JSON strings turned into spaces. A model
/// sometimes breaks a command across lines, and JSON does not allow a raw newline in a string:
/// `"/fill 1 2 3 4 2 6\nminecraft:stone"` fails to parse whole, so the reply would be lost.
fn json_safe(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    for ch in text.chars() {
        if in_string {
            if escaped {
                escaped = false;
                out.push(ch);
            } else if ch == '\\' {
                escaped = true;
                out.push(ch);
            } else if ch == '"' {
                in_string = false;
                out.push(ch);
            } else if matches!(ch, '\n' | '\r' | '\t') {
                out.push(' ');
            } else {
                out.push(ch);
            }
        } else {
            if ch == '"' {
                in_string = true;
            }
            out.push(ch);
        }
    }
    out
}

/// Integer square root, for the sphere's rows.
fn isqrt(n: i32) -> i32 {
    if n <= 0 {
        return 0;
    }
    let mut r = (n as f64).sqrt() as i32;
    while (r + 1) * (r + 1) <= n {
        r += 1;
    }
    while r * r > n {
        r -= 1;
    }
    r
}

/// A shape object of the answer: `{"shape":"sphere","pos":[x,y,z],"radius":5,"block":"minecraft:stone","hollow":false}`.
fn parse_shape(value: &serde_json::Value) -> Option<ShapeWrite> {
    let kind = value.get("shape")?.as_str()?.to_ascii_lowercase();
    if !matches!(kind.as_str(), "sphere" | "cylinder" | "pyramid") {
        return None;
    }
    let pos = value.get("pos")?.as_array()?;
    if pos.len() != 3 {
        return None;
    }
    let pos = [
        pos[0].as_i64()? as i32,
        pos[1].as_i64()? as i32,
        pos[2].as_i64()? as i32,
    ];
    let radius = value
        .get("radius")
        .and_then(|r| r.as_i64())
        .unwrap_or(5)
        .clamp(1, 64) as i32;
    let height = value
        .get("height")
        .and_then(|h| h.as_i64())
        .unwrap_or(radius as i64)
        .clamp(1, 128) as i32;
    let raw = value
        .get("block")
        .and_then(|b| b.as_str())
        .unwrap_or("minecraft:stone")
        .trim();
    if raw.is_empty()
        || raw.len() > 120
        || !raw.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '.' | '[' | ']' | '=' | ',')
        })
    {
        return None;
    }
    let block = if raw.contains(':') {
        raw.to_string()
    } else {
        format!("minecraft:{raw}")
    };
    let hollow = value
        .get("hollow")
        .and_then(|h| h.as_bool())
        .unwrap_or(false);
    Some(ShapeWrite {
        kind,
        pos,
        radius,
        height,
        block,
        hollow,
    })
}

/// The chat commands a shape becomes (fill lines for a solid sphere and cylinder, air fills for
/// a hollow one).
fn shape_commands(shape: &ShapeWrite) -> Vec<String> {
    let [x0, y0, z0] = shape.pos;
    let r = shape.radius;
    let inner = if shape.hollow { (r - 1).max(0) } else { 0 };
    let mut out: Vec<String> = Vec::new();
    match shape.kind.as_str() {
        "sphere" => {
            for y in -r..=r {
                for x in -r..=r {
                    let d2 = x * x + y * y;
                    if d2 > r * r || out.len() >= MAX_SHAPE_COMMANDS {
                        continue;
                    }
                    let zmax = isqrt(r * r - d2);
                    out.push(format!(
                        "fill {} {} {} {} {} {} {}",
                        x0 + x,
                        y0 + y,
                        z0 - zmax,
                        x0 + x,
                        y0 + y,
                        z0 + zmax,
                        shape.block
                    ));
                    if shape.hollow && inner > 0 && d2 <= inner * inner && out.len() < MAX_SHAPE_COMMANDS {
                        let zmin = isqrt(inner * inner - d2);
                        out.push(format!(
                            "fill {} {} {} {} {} {} minecraft:air",
                            x0 + x,
                            y0 + y,
                            z0 - zmin,
                            x0 + x,
                            y0 + y,
                            z0 + zmin
                        ));
                    }
                }
            }
        }
        "cylinder" => {
            for y in 0..shape.height {
                for x in -r..=r {
                    if out.len() >= MAX_SHAPE_COMMANDS {
                        continue;
                    }
                    let zmax = isqrt(r * r - x * x);
                    out.push(format!(
                        "fill {} {} {} {} {} {} {}",
                        x0 + x,
                        y0 + y,
                        z0 - zmax,
                        x0 + x,
                        y0 + y,
                        z0 + zmax,
                        shape.block
                    ));
                    if shape.hollow && inner > 0 && x * x <= inner * inner && out.len() < MAX_SHAPE_COMMANDS {
                        let zmin = isqrt(inner * inner - x * x);
                        out.push(format!(
                            "fill {} {} {} {} {} {} minecraft:air",
                            x0 + x,
                            y0 + y,
                            z0 - zmin,
                            x0 + x,
                            y0 + y,
                            z0 + zmin
                        ));
                    }
                }
            }
        }
        "pyramid" => {
            for k in 0..shape.height {
                let half = (r - k).max(0);
                if out.len() >= MAX_SHAPE_COMMANDS {
                    break;
                }
                out.push(format!(
                    "fill {} {} {} {} {} {} {}",
                    x0 - half,
                    y0 + k,
                    z0 - half,
                    x0 + half,
                    y0 + k,
                    z0 + half,
                    shape.block
                ));
            }
        }
        _ => {}
    }
    out
}

/// The steps in a reply, between the outermost brackets.
fn parse(reply: &str) -> Vec<Step> {
    let (Some(start), Some(end)) = (reply.find('['), reply.rfind(']')) else {
        return Vec::new();
    };
    if end <= start {
        return Vec::new();
    }
    let cleaned = json_safe(&reply[start..=end]);
    let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(&cleaned) else {
        return Vec::new();
    };
    let mut steps = Vec::new();
    for item in &items {
        let step = match item {
            serde_json::Value::String(raw) => allowed_line(raw).map(Step::Command),
            serde_json::Value::Object(_) => parse_block(item)
                .map(Step::Block)
                .or_else(|| parse_shape(item).map(Step::Shape)),
            _ => None,
        };
        if let Some(step) = step {
            steps.push(step);
        }
        if steps.len() >= MAX_COMMANDS {
            break;
        }
    }
    steps
}

/// Asks the model on its own thread, so a slow plan never holds a tick.
fn spawn(
    config: Config,
    text: String,
    attachments: Vec<Attachment>,
    sender: Sender<Plan>,
) {
    let worker = sender.clone();
    let spawned = std::thread::Builder::new()
        .name("DeepSeek build".into())
        .spawn(move || {
            let plan = match request(
                &config,
                &[("user".to_string(), text)],
                384_000,
                &attachments,
                None,
            ) {
                Ok(reply) => {
                    let steps = parse(&reply);
                    Plan {
                        steps,
                        note: reply,
                    }
                }
                Err(problem) => Plan {
                    steps: Vec::new(),
                    note: problem,
                },
            };
            let _ = worker.send(plan);
        });
    if spawned.is_err() {
        let _ = sender.send(Plan {
            steps: Vec::new(),
            note: "无法创建网络线程".to_string(),
        });
    }
}

/// Whether a plan or a client-generated build is still going.
pub(super) fn busy() -> bool {
    let build = build().lock().unwrap();
    build.pending || !build.queue.is_empty()
}

/// Queues client-generated commands (a `/pixelart` wall) for the paced sending.
pub(super) fn enqueue_commands(now: u64, commands: Vec<String>) -> bool {
    let mut build = build().lock().unwrap();
    if build.pending || !build.queue.is_empty() {
        return false;
    }
    build.total = commands.len();
    build.skipped = 0;
    build.queue = commands.into_iter().map(Step::Command).collect();
    build.wait_until = now + 1;
    true
}

impl crate::game::ClientGame<'_> {
    /// The current dimension's y range (`min_y` to `min_y + height - 1`).
    fn world_y_range(&self, lp: &crate::game::ClientTurn) -> (i32, i32) {
        let height = self.dimension_type(lp).height;
        (height.min_y, height.min_y + height.height - 1)
    }

    /// Whether a `/fill` or `/setblock` command's y coordinates are inside this world.
    fn command_in_world(&self, lp: &crate::game::ClientTurn, command: &str) -> bool {
        let (min_y, max_y) = self.world_y_range(lp);
        let tokens: Vec<&str> = command.split_whitespace().collect();
        let ys: &[usize] = match tokens.first().copied() {
            Some("fill") => &[2, 5],
            Some("setblock") => &[2],
            _ => return true,
        };
        ys.iter().all(|&i| {
            tokens
                .get(i)
                .and_then(|t| t.parse::<i32>().ok())
                .is_some_and(|y| y >= min_y && y <= max_y)
        })
    }

    /// A compact view of the blocks around the player, for /build's prompt and /scan: the height
    /// map of the highest block per column, and the block kinds above the player's feet with their
    /// count and bounds.
    pub(super) fn surroundings(
        &self,
        lp: &crate::game::ClientTurn,
        radius: i32,
        down: i32,
        up: i32,
    ) -> String {
        let Some(player) = lp.common.pl.player.as_ref() else {
            return String::new();
        };
        let px = player.position.x.floor() as i32;
        let py = player.position.y.floor() as i32;
        let pz = player.position.z.floor() as i32;
        let (min_y, max_y) = self.world_y_range(lp);
        let low = (py - down).max(min_y);
        let high = (py + up).min(max_y);
        let facts = self.common.res.facts();
        let width = (radius * 2 + 1) as usize;
        // 空气不列出：高度图和下面的方块统计都只写非空气方块。
        let mut text = format!(
            "你周围的方块（以你为中心，水平 ±{radius} 格；这里的高度相对你脚下的 y={py}；空气不列出）：\n高度图（每行一个 z，数字是该列最高方块相对你脚下的高度，? = 这一列没有方块）：\n"
        );
        let mut tops: Vec<Vec<Option<i32>>> = Vec::with_capacity(width);
        for z in (pz - radius)..=(pz + radius) {
            let mut row = format!("z={z}:");
            let mut row_tops = Vec::with_capacity(width);
            for x in (px - radius)..=(px + radius) {
                let mut top = None;
                for y in (low..=high).rev() {
                    if !facts.is_air(lp.common.lv.world.block(x, y, z)) {
                        top = Some(y - py);
                        break;
                    }
                }
                match top {
                    Some(height) => row.push_str(&format!(" {height}")),
                    None => row.push_str(" ?"),
                }
                row_tops.push(top);
            }
            text.push_str(&row);
            text.push('\n');
            tops.push(row_tops);
        }
        // The kinds above the feet, most common first, with their bounds. Only up to each
        // column's highest block: the air above it is not read at all.
        let mut kinds: HashMap<String, (usize, [i32; 3], [i32; 3])> = HashMap::new();
        for (z_index, row_tops) in tops.iter().enumerate() {
            let z = pz - radius + z_index as i32;
            for (x_index, top) in row_tops.iter().enumerate() {
                let Some(top) = top else {
                    continue;
                };
                let x = px - radius + x_index as i32;
                let top = py + top;
                if top < py {
                    continue;
                }
                for y in py..=top {
                    let state = lp.common.lv.world.block(x, y, z);
                    if facts.is_air(state) {
                        continue;
                    }
                    let name = facts.get(state).name.to_string();
                    match kinds.entry(name) {
                        std::collections::hash_map::Entry::Occupied(mut entry) => {
                            let (count, lo, hi) = entry.get_mut();
                            *count += 1;
                            lo[0] = lo[0].min(x);
                            lo[1] = lo[1].min(y);
                            lo[2] = lo[2].min(z);
                            hi[0] = hi[0].max(x);
                            hi[1] = hi[1].max(y);
                            hi[2] = hi[2].max(z);
                        }
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            entry.insert((1, [x, y, z], [x, y, z]));
                        }
                    }
                }
            }
        }
        let mut list: Vec<_> = kinds.into_iter().collect();
        list.sort_by(|a, b| b.1.0.cmp(&a.1.0));
        text.push_str("你脚以上的方块（种类 × 数量，坐标范围）：\n");
        for (name, (count, lo, hi)) in list.iter().take(12) {
            text.push_str(&format!(
                "- {name} × {count}（x={}..={}, y={}..={}, z={}..={}）\n",
                lo[0], hi[0], lo[1], hi[1], lo[2], hi[2]
            ));
        }
        if list.len() > 12 {
            text.push_str(&format!("… 还有 {} 种\n", list.len() - 12));
        }
        text
    }

    /// Turns the game's command feedback off for this build (when it is on): the server then
    /// sends no line per command. Errors still show. `restore_feedback` puts it back.
    pub(super) fn silence_feedback(&mut self, lp: &mut crate::game::ClientTurn) {
        let on = self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SEND_COMMAND_FEEDBACK);
        let mut off = feedback_off().lock().unwrap();
        if on && !*off {
            *off = true;
            drop(off);
            self.send_signed_chat_input(lp, "/gamerule send_command_feedback false");
        }
    }

    /// Turns command feedback back on if this build turned it off.
    pub(super) fn restore_feedback(&mut self, lp: &mut crate::game::ClientTurn) {
        let mut off = feedback_off().lock().unwrap();
        if *off {
            *off = false;
            drop(off);
            self.send_signed_chat_input(lp, "/gamerule send_command_feedback true");
        }
    }

    /// The chat box's line: `/build` and `!build` are ours. Returns whether it was, so the caller
    /// leaves the message unsent.
    pub(super) fn build_chat_line(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        message: &str,
    ) -> bool {
        let rest = match message {
            "/build" | "!build" => "",
            _ => match message
                .strip_prefix("/build ")
                .or_else(|| message.strip_prefix("!build "))
            {
                Some(rest) => rest,
                None => return false,
            },
        };
        let rest = rest.trim();
        if rest.is_empty() {
            let text = "用法：/build 在我面前搭个 5×5 的木头小屋（需要开作弊或是 OP）";
            self.deepseek_say(Self::deepseek_line("[建造] ", text, YELLOW));
            return true;
        }
        self.build_ask(lp, rest);
        true
    }

    /// One plan asked for, with where the player stands.
    fn build_ask(&mut self, lp: &mut crate::game::ClientTurn, description: &str) {
        let config = read_config();
        if config.api_key.trim().is_empty() {
            let text = "还没有密钥：先发送 /ai key <密钥>";
            self.deepseek_say(Self::deepseek_line("[建造] ", text, YELLOW));
            return;
        }
        let (at, facing) = match lp.common.pl.player.as_ref() {
            Some(player) => (
                [
                    player.position.x,
                    player.position.y,
                    player.position.z,
                ],
                facing_word(player.yaw),
            ),
            None => {
                let text = "还没进入世界";
                self.deepseek_say(Self::deepseek_line("[建造] ", text, RED));
                return;
            }
        };
        let busy = {
            let build = build().lock().unwrap();
            build.pending || !build.queue.is_empty()
        };
        if busy {
            let text = "还在施工，等这一轮做完";
            self.deepseek_say(Self::deepseek_line("[建造] ", text, YELLOW));
            return;
        }
        let sender = {
            let mut build = build().lock().unwrap();
            build.pending = true;
            build.description = description.to_string();
            build.anchor = [
                at[0].floor() as i32,
                at[1].floor() as i32,
                at[2].floor() as i32,
            ];
            build.sender.clone()
        };
        let echo = format!("正在规划：{}", clip(description, 60));
        self.deepseek_say(Self::deepseek_line("[建造] ", &echo, GRAY));
        let attachments = take_attachments();
        let bounds = self.world_y_range(lp);
        let flat = self.level_flat();
        let mut past = past_text();
        past.push_str(&super::deepseek::chat_history_text());
        let scan = if config.scan {
            self.surroundings(lp, config.scan_radius, config.scan_down, config.scan_up)
        } else {
            String::new()
        };
        spawn(
            config,
            prompt(description, at, facing, bounds, flat, &past, &scan),
            attachments,
            sender,
        );
    }

    /// Takes a finished plan, then sends one item every `TICK_GAP` ticks. Called from `Game::tick`
    /// beside `deepseek_tick`, so it runs on the window's thread.
    pub(super) fn build_tick(&mut self, lp: &mut crate::game::ClientTurn) {
        let now = self.common.ticks;
        let mut arrived = None;
        {
            let mut build = build().lock().unwrap();
            if let Ok(plan) = build.receiver.try_recv() {
                build.pending = false;
                arrived = Some(plan);
            }
        }
        if let Some(plan) = arrived {
            let Plan { steps, note } = plan;
            if steps.is_empty() {
                super::deepseek::note_error(&note);
                let text = format!("没能生成命令：{}", note.trim());
                self.deepseek_say(Self::deepseek_line("[建造] ", &text, RED));
                return;
            }
            let mut queue: VecDeque<Step> = VecDeque::new();
            let mut total = 0;
            for step in steps {
                match step {
                    Step::Shape(shape) => {
                        for line in shape_commands(&shape) {
                            queue.push_back(Step::Command(line));
                            total += 1;
                        }
                    }
                    other => {
                        queue.push_back(other);
                        total += 1;
                    }
                }
            }
            if total == 0 {
                let text = "没能生成命令：形状参数无效";
                super::deepseek::note_error(text);
                self.deepseek_say(Self::deepseek_line("[建造] ", text, RED));
                return;
            }
            let (description, anchor) = {
                let build = build().lock().unwrap();
                (build.description.clone(), build.anchor)
            };
            remember_build(&description, anchor, total, &queue);
            {
                let mut build = build().lock().unwrap();
                build.queue = queue;
                build.total = total;
                build.skipped = 0;
                build.wait_until = now + 1;
            }
            let text = format!("规划了 {total} 条，开始施工");
            self.deepseek_say(Self::deepseek_line("[建造] ", &text, GRAY));
            self.silence_feedback(lp);
            return;
        }
        let mut batch = Vec::new();
        let mut left = 0;
        {
            let mut build = build().lock().unwrap();
            if !build.queue.is_empty() && now >= build.wait_until {
                for _ in 0..batch_size() {
                    match build.queue.pop_front() {
                        Some(step) => batch.push(step),
                        None => break,
                    }
                }
                build.wait_until = now + tick_gap();
                left = build.queue.len();
            }
        }
        if batch.is_empty() {
            return;
        }
        *quiet_until().lock().unwrap() = Some(Instant::now() + Duration::from_secs(3));
        for step in batch {
        match step {
            Step::Command(command) => {
                if self.command_in_world(lp, &command) {
                    self.send_signed_chat_input(lp, &format!("/{command}"));
                } else {
                    build().lock().unwrap().skipped += 1;
                }
            }
            Step::Block(write) => {
                let at = write.pos;
                // The block first (a short command), then its command through the packet a command
                // block's edit screen sends: the chat's length limit does not apply.
                self.send_signed_chat_input(lp, &format!(
                    "/setblock {} {} {} {}",
                    at[0], at[1], at[2], write.block
                ));
                let length = write.command.chars().count();
                self.send(lp, S::SetCommandBlock(play::SetCommandBlock {
                    pos: at,
                    command: write.command,
                    mode: write.mode,
                    flags: i8::from(write.auto) << 2,
                }));
                let text = format!(
                    "命令方块 ({} {} {}) 已写入 {length} 字",
                    at[0], at[1], at[2]
                );
                self.deepseek_say(Self::deepseek_line("[建造] ", &text, GRAY));
            }
            // A shape is expanded into commands when the plan arrives; it never reaches here.
            Step::Shape(_) => {}
        }
        }
        if left == 0 {
            let (total, skipped) = {
                let build = build().lock().unwrap();
                (build.total, build.skipped)
            };
            self.restore_feedback(lp);
            if skipped > 0 {
                let text = format!("有 {skipped} 条命令的 y 坐标超出世界高度，已跳过");
                self.deepseek_say(Self::deepseek_line("[建造] ", &text, YELLOW));
            }
            let text = format!("施工完成（{total} 项）");
            self.deepseek_say(Self::deepseek_line("[建造] ", &text, WHITE));
        }
    }
}
