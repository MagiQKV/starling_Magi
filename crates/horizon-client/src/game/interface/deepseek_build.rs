//! `/build <描述>`: DeepSeek writes Minecraft commands and the client runs them.
//!
//! The model never acts through the mod API: it answers with a JSON array whose items are
//! `/fill` and `/setblock` lines, or command blocks (`{"pos":[x,y,z],"kind":"impulse|repeating|chain","command":"..."}`)
//! written through the command block packet, which the chat's length limit does not bound.
//! Commands are sent as the player's own, so the server decides what is legal. Single player needs
//! cheats on; on a server, you need to be op.

use super::deepseek::{Attachment, Config, clip, read_config, request, take_attachment};
use super::Game;
use horizon_client::text::{GRAY, RED, WHITE, YELLOW};
use horizon_protocol::packets::play::{Serverbound as S, SetCommandBlock};
use std::{
    collections::VecDeque,
    sync::{
        Mutex, OnceLock,
        mpsc::{self, Receiver, Sender},
    },
};

/// The commands a plan may use: the batch builders, nothing that touches player data.
const ALLOWED: [&str; 2] = ["fill ", "setblock "];
/// How many items one plan may hold.
const MAX_COMMANDS: usize = 30;
/// Ticks between two items, so a batch is not one burst.
const TICK_GAP: u64 = 2;

/// What one item of a plan does: a chat command, or a command block filled through its packet.
enum Step {
    Command(String),
    Block(BlockWrite),
}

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
        })
    })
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

/// The instruction the model answers.
fn prompt(description: &str, at: [f64; 3], facing: &str) -> String {
    format!(
        "你在玩《我的世界》。玩家站在 x={:.1}, y={:.1}, z={:.1}，面朝{facing}。\n\
         需求：{description}\n\
         只输出一个 JSON 数组，不要解释、不要 Markdown 代码块。数组元素可以是两种：\n\
         1. 命令字符串，只能用 /fill 和 /setblock；\n\
         2. 命令方块对象，形如 {{\"pos\":[x,y,z],\"kind\":\"impulse|repeating|chain\",\
         \"command\":\"要写入的命令，不带斜杠\"}}，用来把长命令写进命令方块，长度不受聊天限制。\n\
         规则：坐标取整数，都在玩家周围 24 格内；每条 fill 的跨度不超过 16 格；\
         方块 id 用合法的 minecraft: 前缀，例如 minecraft:oak_planks。最多 {MAX_COMMANDS} 个元素。\n\
         示例：[\"/fill 100 64 -20 104 64 -24 minecraft:oak_planks\", \
         {{\"pos\":[102,64,-22],\"kind\":\"impulse\",\"command\":\"give @p minecraft:stick\"}}]",
        at[0], at[1], at[2]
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
            serde_json::Value::Object(_) => parse_block(item).map(Step::Block),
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
    attachment: Option<Attachment>,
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
                attachment.as_ref(),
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

impl Game<'_> {
    /// The chat box's line: `/build` and `!build` are ours. Returns whether it was, so the caller
    /// leaves the message unsent.
    pub(super) fn build_chat_line(&mut self, message: &str) -> bool {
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
        self.build_ask(rest);
        true
    }

    /// One plan asked for, with where the player stands.
    fn build_ask(&mut self, description: &str) {
        let config = read_config();
        if config.api_key.trim().is_empty() {
            let text = "还没有密钥：先发送 /ai key <你的 DeepSeek API Key>";
            self.deepseek_say(Self::deepseek_line("[建造] ", text, YELLOW));
            return;
        }
        let (at, facing) = match self.player.as_ref() {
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
            build.sender.clone()
        };
        let echo = format!("正在规划：{}", clip(description, 60));
        self.deepseek_say(Self::deepseek_line("[建造] ", &echo, GRAY));
        let attachment = take_attachment();
        spawn(config, prompt(description, at, facing), attachment, sender);
    }

    /// Takes a finished plan, then sends one item every `TICK_GAP` ticks. Called from `Game::tick`
    /// beside `deepseek_tick`, so it runs on the window's thread.
    pub(super) fn build_tick(&mut self) {
        let now = self.ticks;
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
                let text = format!("没能生成命令：{}", clip(&note, 200));
                self.deepseek_say(Self::deepseek_line("[建造] ", &text, RED));
                return;
            }
            let total = steps.len();
            {
                let mut build = build().lock().unwrap();
                build.queue = steps.into_iter().collect();
                build.total = total;
                build.wait_until = now + 1;
            }
            let text = format!("规划了 {total} 条，开始施工");
            self.deepseek_say(Self::deepseek_line("[建造] ", &text, GRAY));
            return;
        }
        let mut next = None;
        let mut left = 0;
        {
            let mut build = build().lock().unwrap();
            if !build.queue.is_empty() && now >= build.wait_until {
                next = build.queue.pop_front();
                build.wait_until = now + TICK_GAP;
                left = build.queue.len();
            }
        }
        let Some(step) = next else {
            return;
        };
        match step {
            Step::Command(command) => {
                self.send_chat_from_screen(&format!("/{command}"));
            }
            Step::Block(write) => {
                let at = write.pos;
                // The block first (a short command), then its command through the packet a command
                // block's edit screen sends: the chat's length limit does not apply.
                self.send_chat_from_screen(&format!(
                    "/setblock {} {} {} {}",
                    at[0], at[1], at[2], write.block
                ));
                let length = write.command.chars().count();
                self.send(S::SetCommandBlock(SetCommandBlock {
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
        }
        if left == 0 {
            let total = build().lock().unwrap().total;
            let text = format!("施工完成（{total} 项）");
            self.deepseek_say(Self::deepseek_line("[建造] ", &text, WHITE));
        }
    }
}
