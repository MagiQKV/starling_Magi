//! `/build <描述>`: DeepSeek writes Minecraft commands and the client runs them.
//!
//! The model never acts through the mod API: it answers with a JSON array of `/fill` and
//! `/setblock` lines, which are checked here and sent as the player's own commands, so the server
//! decides what is legal. Single player needs cheats on; on a server, you need to be op.

use super::deepseek::{Config, clip, read_config, request};
use super::Game;
use horizon_client::text::{GRAY, RED, WHITE, YELLOW};
use std::{
    collections::VecDeque,
    sync::{
        Mutex, OnceLock,
        mpsc::{self, Receiver, Sender},
    },
};

/// The commands a plan may use: the batch builders, nothing that touches player data.
const ALLOWED: [&str; 2] = ["fill ", "setblock "];
/// How many lines one plan may hold.
const MAX_COMMANDS: usize = 30;
/// Ticks between two lines, so a batch is not one burst.
const TICK_GAP: u64 = 2;

/// The model's answer: the commands, or why there are none.
struct Plan {
    commands: Vec<String>,
    note: String,
}

/// What the game thread and the worker thread share.
struct Build {
    sender: Sender<Plan>,
    receiver: Receiver<Plan>,
    /// The lines still to send.
    queue: VecDeque<String>,
    /// A plan is being written.
    pending: bool,
    /// The tick from which the next line may go.
    wait_until: u64,
    /// How many lines the current plan held.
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
         只输出一个 JSON 数组，不要解释、不要 Markdown 代码块。数组元素是命令字符串，\
         只能使用 /fill 和 /setblock。\n\
         规则：坐标取整数，都在玩家周围 24 格内；每条 fill 的跨度不超过 16 格；\
         方块 id 用合法的 minecraft: 前缀，例如 minecraft:oak_planks。最多 {MAX_COMMANDS} 条。\n\
         示例：[\"/fill 100 64 -20 104 64 -24 minecraft:oak_planks\", \
         \"/setblock 102 65 -22 minecraft:oak_door\"]",
        at[0], at[1], at[2]
    )
}

/// One line of the answer, when it is a command this client may run.
fn allowed_line(raw: &str) -> Option<String> {
    let command = raw.trim().trim_start_matches('/').trim();
    if command.len() > 200 {
        return None;
    }
    if !ALLOWED.iter().any(|prefix| command.starts_with(*prefix)) {
        return None;
    }
    Some(command.to_string())
}

/// The commands in a reply, between the outermost brackets.
fn parse(reply: &str) -> Vec<String> {
    let (Some(start), Some(end)) = (reply.find('['), reply.rfind(']')) else {
        return Vec::new();
    };
    if end <= start {
        return Vec::new();
    }
    let Ok(items) = serde_json::from_str::<Vec<String>>(&reply[start..=end]) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| allowed_line(item))
        .take(MAX_COMMANDS)
        .collect()
}

/// Asks the model on its own thread, so a slow plan never holds a tick.
fn spawn(config: Config, text: String, sender: Sender<Plan>) {
    let worker = sender.clone();
    let spawned = std::thread::Builder::new()
        .name("DeepSeek build".into())
        .spawn(move || {
            let plan = match request(&config, &[("user".to_string(), text)]) {
                Ok(reply) => {
                    let commands = parse(&reply);
                    Plan {
                        commands,
                        note: reply,
                    }
                }
                Err(problem) => Plan {
                    commands: Vec::new(),
                    note: problem,
                },
            };
            let _ = worker.send(plan);
        });
    if spawned.is_err() {
        let _ = sender.send(Plan {
            commands: Vec::new(),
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
        spawn(config, prompt(description, at, facing), sender);
    }

    /// Takes a finished plan, then sends one line every `TICK_GAP` ticks. Called from
    /// `Game::tick` beside `deepseek_tick`, so it runs on the window's thread.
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
            let Plan { commands, note } = plan;
            if commands.is_empty() {
                let text = format!("没能生成命令：{}", clip(&note, 200));
                self.deepseek_say(Self::deepseek_line("[建造] ", &text, RED));
                return;
            }
            let total = commands.len();
            {
                let mut build = build().lock().unwrap();
                build.queue = commands.into_iter().collect();
                build.total = total;
                build.wait_until = now + 1;
            }
            let text = format!("规划了 {total} 条命令，开始施工");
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
        let Some(command) = next else {
            return;
        };
        self.send_chat_from_screen(&format!("/{command}"));
        if left == 0 {
            let total = build().lock().unwrap().total;
            let text = format!("施工完成（{total} 条命令）");
            self.deepseek_say(Self::deepseek_line("[建造] ", &text, WHITE));
        }
    }
}
