//! DeepSeek in the chat box: `!ai <question>` asks the model, `/ai key <key>` stores the API key,
//! and the answer arrives as a chat line.
//!
//! The settings live in `deepseek.txt` in the game folder (the one holding `options.txt`), written
//! the first time a key is set:
//!
//! ```text
//! api_key=sk-...
//! model=deepseek-chat
//! base_url=https://api.deepseek.com
//! ```
//!
//! A request runs on a thread of its own, so a slow answer never holds a tick; `deepseek_tick`
//! collects it on the game thread and puts it in the chat. `crates/horizon-client/src/game/` is
//! discovered by `build.rs`, so this file needs no module declaration.

use super::Screen;
use sunrise_client::chat::ChatSource;
use sunrise_game_data::text::{AQUA, GRAY, RED, WHITE, YELLOW};
use sunrise_game_data::text::Text;
use std::{
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::Duration,
};

/// What the chat box accepts: `!ai ` and `/ai `, and the bare word for the usage line.
const PREFIXES: [&str; 2] = ["!ai ", "/ai "];

/// The system prompt every request carries.
const SYSTEM: &str = "你是《我的世界》里的助手。用中文回答，简洁直接，最多三行，每行不超过四十个字。不要使用 Markdown。";

/// The answer's longest showing length; the chat is one line a message.
const ANSWER_LIMIT: usize = 600;

/// The conversation kept for context: the newest messages, the system prompt is added per request.
const HISTORY_LIMIT: usize = 8;

/// One finished request, from the worker thread to the game thread.
struct Reply {
    /// What the chat shows.
    text: String,
    /// The assistant's answer, kept in the conversation; `None` for a failure.
    answer: Option<String>,
}

/// A file picked for the next request: an image goes to the model as an image block (vision), a
/// text file as its text.
pub(super) struct Attachment {
    pub(super) name: String,
    pub(super) image: bool,
    pub(super) data: Vec<u8>,
}

/// The image types the Vision API reads (it reads the content, not the name).
fn mime_of(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

/// Base64, for an inline `data:` image URL.
fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// 16 concrete colours, close to Minecraft's, for `/pixelart`.
const PIXEL_PALETTE: [(&str, u8, u8, u8); 16] = [
    ("minecraft:white_concrete", 0xCF, 0xD5, 0xD6),
    ("minecraft:orange_concrete", 0xE0, 0x61, 0x01),
    ("minecraft:magenta_concrete", 0xA5, 0x4D, 0x98),
    ("minecraft:light_blue_concrete", 0x23, 0x89, 0xC6),
    ("minecraft:yellow_concrete", 0xF1, 0xAF, 0x15),
    ("minecraft:lime_concrete", 0x5E, 0xA8, 0x18),
    ("minecraft:pink_concrete", 0xD5, 0x65, 0x8F),
    ("minecraft:gray_concrete", 0x36, 0x39, 0x3D),
    ("minecraft:light_gray_concrete", 0x7D, 0x7D, 0x73),
    ("minecraft:cyan_concrete", 0x15, 0x77, 0x88),
    ("minecraft:purple_concrete", 0x64, 0x20, 0x9C),
    ("minecraft:blue_concrete", 0x2C, 0x2E, 0x8F),
    ("minecraft:brown_concrete", 0x60, 0x3C, 0x20),
    ("minecraft:green_concrete", 0x49, 0x5B, 0x24),
    ("minecraft:red_concrete", 0x8E, 0x21, 0x21),
    ("minecraft:black_concrete", 0x08, 0x0A, 0x0F),
];

/// The concrete closest to an RGB colour.
fn nearest_block(r: u8, g: u8, b: u8) -> &'static str {
    PIXEL_PALETTE
        .iter()
        .min_by_key(|(_, pr, pg, pb)| {
            let dr = i32::from(r) - i32::from(*pr);
            let dg = i32::from(g) - i32::from(*pg);
            let db = i32::from(b) - i32::from(*pb);
            dr * dr + dg * dg + db * db
        })
        .map(|(id, _, _, _)| *id)
        .unwrap_or("minecraft:white_concrete")
}

/// One `/pxm` request waiting for the model's block grid.
struct PxmPending {
    receiver: Receiver<Result<Vec<Vec<String>>, String>>,
    cx: i32,
    cz: i32,
    py: i32,
    rx: i32,
    rz: i32,
    width: u32,
    height: u32,
}

static PXM: OnceLock<Mutex<Option<PxmPending>>> = OnceLock::new();

fn pxm() -> &'static Mutex<Option<PxmPending>> {
    PXM.get_or_init(|| Mutex::new(None))
}

/// The model's answer to `/pxm`: a grid of block ids. Its row and column counts are not required
/// to be exact (a model miscounts a 64-wide grid): a grid of another size is resampled to
/// `width` × `height` by repetition, so the wall still comes out at the size asked for.
/// The model's answer to `/pxm`: a grid of block ids. Its row and column counts must be exactly
/// `width` × `height`; a mismatch is an error the caller retries once with a correction.
fn parse_grid(reply: &str, width: u32, height: u32) -> Result<Vec<Vec<String>>, String> {
    let (Some(start), Some(end)) = (reply.find('['), reply.rfind(']')) else {
        return Err("模型没有给出数组".to_string());
    };
    let value: serde_json::Value =
        serde_json::from_str(&reply[start..=end]).map_err(|e| format!("解析失败: {e}"))?;
    let rows = value.as_array().ok_or("不是数组")?;
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut widest = 0usize;
    for row in rows {
        let cells = row.as_array().ok_or("有一行不是数组")?;
        let mut ids = Vec::with_capacity(cells.len());
        for cell in cells {
            let raw = cell.as_str().unwrap_or("").trim();
            let id = if raw.contains(':') {
                raw.to_string()
            } else {
                format!("minecraft:{raw}")
            };
            if id.len() > 120
                || !id.chars().all(|c| {
                    c.is_ascii_alphanumeric()
                        || matches!(c, ':' | '_' | '-' | '.' | '[' | ']' | '=' | ',')
                })
            {
                return Err(format!("方块 id 不合法：{raw}"));
            }
            ids.push(id);
        }
        if ids.is_empty() {
            continue;
        }
        widest = widest.max(ids.len());
        out.push(ids);
    }
    if out.is_empty() {
        return Err("模型给出的数组是空的".to_string());
    }
    let width_now = widest;
    let height_now = out.len();
    // Rows of different lengths are padded with their last block.
    for row in &mut out {
        let last = row.last().cloned().unwrap_or_else(|| "minecraft:air".to_string());
        while row.len() < width_now {
            row.push(last.clone());
        }
    }
    if width_now != width as usize || height_now != height as usize {
        return Err(format!(
            "尺寸不对：模型返回 {width_now} 列 × {height_now} 行，需要 {width} 列 × {height} 行"
        ));
    }
    Ok(out)
}

/// The fill commands a block grid becomes on the wall.
fn wall_commands(
    grid: &[Vec<String>],
    cx: i32,
    cz: i32,
    py: i32,
    rx: i32,
    rz: i32,
) -> Vec<String> {
    let height = grid.len() as u32;
    let width = grid.first().map_or(0, Vec::len) as u32;
    let mut out = Vec::new();
    for (row, cells) in grid.iter().enumerate() {
        let y = py + (height as i32 - 1 - row as i32);
        let mut col = 0usize;
        while col < cells.len() {
            let block = &cells[col];
            let start = col;
            col += 1;
            while col < cells.len() && cells[col] == *block {
                col += 1;
            }
            let off1 = start as i32 - width as i32 / 2;
            let off2 = (col - 1) as i32 - width as i32 / 2;
            out.push(format!(
                "fill {} {} {} {} {} {} {}",
                cx + rx * off1,
                y,
                cz + rz * off1,
                cx + rx * off2,
                y,
                cz + rz * off2,
                block
            ));
        }
    }
    out
}

/// What the game thread and the worker thread share.
struct Chat {
    sender: Sender<Reply>,
    receiver: Receiver<Reply>,
    /// The conversation sent with the next request, as `(role, content)`.
    history: Vec<(String, String)>,
    /// A request is in flight.
    pending: bool,
    /// The file the next request carries (a picked image or text file).
    attachment: Option<Attachment>,
}

static CHAT: OnceLock<Mutex<Chat>> = OnceLock::new();

/// The shared chat state, made on first use so no `Game` field has to hold it.
fn chat() -> &'static Mutex<Chat> {
    CHAT.get_or_init(|| {
        let (sender, receiver) = mpsc::channel();
        Mutex::new(Chat {
            sender,
            receiver,
            history: Vec::new(),
            pending: false,
            attachment: None,
        })
    })
}

/// The DeepSeek connection settings.
#[derive(Clone)]
pub(super) struct Config {
    pub(super) api_key: String,
    pub(super) model: String,
    pub(super) base_url: String,
    /// The thinking-mode switch written by /think; None leaves the API's default (on).
    pub(super) thinking: Option<bool>,
    /// The ticks between two build commands written by /tick, 1..=10; None leaves 2.
    pub(super) tick: Option<u64>,
    /// The build commands sent per tick written by /batch, 1..=128; None leaves 1.
    pub(super) batch: Option<u64>,
}

/// `deepseek.txt` in the game folder.
fn settings_path() -> PathBuf {
    sunrise_level::logging::player_dir().join("deepseek.txt")
}

/// The settings from the file, with the environment's key under it.
pub(super) fn read_config() -> Config {
    let mut config = Config {
        api_key: std::env::var("DEEPSEEK_API_KEY").unwrap_or_default(),
        model: "deepseek-flash".to_string(),
        base_url: "https://api.deepseek.com".to_string(),
        thinking: None,
        tick: None,
        batch: None,
    };
    let Ok(text) = std::fs::read_to_string(settings_path()) else {
        return config;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "api_key" if !value.is_empty() => config.api_key = value.to_string(),
            "model" if !value.is_empty() => config.model = value.to_string(),
            "base_url" if !value.is_empty() => config.base_url = value.to_string(),
            "thinking" => {
                config.thinking = match value {
                    "true" | "on" | "enabled" | "1" => Some(true),
                    "false" | "off" | "disabled" | "0" => Some(false),
                    _ => None,
                };
            }
            "tick" => {
                config.tick = value
                    .parse::<u64>()
                    .ok()
                    .filter(|v| (1..=10).contains(v));
            }
            "batch" => {
                config.batch = value
                    .parse::<u64>()
                    .ok()
                    .filter(|v| (1..=128).contains(v));
            }
            _ => {}
        }
    }
    config
}

/// Keeps the file's other lines and writes the key, so `/ai key` works without a file manager.
fn write_api_key(key: &str) -> std::io::Result<()> {
    let path = settings_path();
    let mut text = String::new();
    if let Ok(old) = std::fs::read_to_string(&path) {
        for line in old.lines() {
            if line.trim_start().starts_with("api_key") {
                continue;
            }
            text.push_str(line);
            text.push('\n');
        }
    }
    if text.trim().is_empty() {
        text.push_str("# DeepSeek: /ai key <密钥> 设置，/ai <问题> 提问\n");
        text.push_str("base_url=https://api.deepseek.com\n");
    }
    text.push_str("api_key=");
    text.push_str(key);
    text.push('\n');
    std::fs::write(path, text)
}

/// `/model <name>`: keeps the file's other lines and writes the model, read again on every
/// request, so a change needs no restart.
pub(super) fn write_model(model: &str) -> std::io::Result<()> {
    let path = settings_path();
    let mut text = String::new();
    if let Ok(old) = std::fs::read_to_string(&path) {
        for line in old.lines() {
            if line
                .split_once('=')
                .is_some_and(|(key, _)| key.trim() == "model")
            {
                continue;
            }
            text.push_str(line);
            text.push('\n');
        }
    }
    if text.trim().is_empty() {
        text.push_str("# DeepSeek: /ai key <密钥> 设置，/ai <问题> 提问\n");
        text.push_str("base_url=https://api.deepseek.com\n");
    }
    text.push_str("model=");
    text.push_str(model);
    text.push('\n');
    std::fs::write(path, text)
}

/// The ticks between two build commands: `/tick`, or `tick=` in `deepseek.txt`, else 2.
static TICK_GAP: OnceLock<AtomicU64> = OnceLock::new();

/// The ticks between two `/build` commands (1..=10).
pub(super) fn tick_gap() -> u64 {
    TICK_GAP
        .get_or_init(|| AtomicU64::new(read_config().tick.unwrap_or(2)))
        .load(Ordering::Relaxed)
}

/// `/tick <1..=10>`: sets the gap and writes it to `deepseek.txt`.
pub(super) fn set_tick_gap(value: u64) -> std::io::Result<()> {
    let value = value.clamp(1, 10);
    tick_gap();
    if let Some(gap) = TICK_GAP.get() {
        gap.store(value, Ordering::Relaxed);
    }
    write_setting("tick", &value.to_string())
}

/// The build commands sent per tick: `/batch`, or `batch=` in `deepseek.txt`, else 1.
static BATCH: OnceLock<AtomicU64> = OnceLock::new();

/// How many `/build` commands go out each tick (1..=64).
pub(super) fn batch_size() -> u64 {
    BATCH
        .get_or_init(|| AtomicU64::new(read_config().batch.unwrap_or(1)))
        .load(Ordering::Relaxed)
}

/// `/batch <1..=128>`: sets the per-tick count and writes it to `deepseek.txt`.
pub(super) fn set_batch_size(value: u64) -> std::io::Result<()> {
    let value = value.clamp(1, 128);
    batch_size();
    if let Some(batch) = BATCH.get() {
        batch.store(value, Ordering::Relaxed);
    }
    write_setting("batch", &value.to_string())
}

/// Replaces a setting line in `deepseek.txt` (or adds it), keeping the rest of the file.
fn write_setting(key: &str, value: &str) -> std::io::Result<()> {
    let path = settings_path();
    let mut text = String::new();
    if let Ok(old) = std::fs::read_to_string(&path) {
        for line in old.lines() {
            if line.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
                continue;
            }
            text.push_str(line);
            text.push('\n');
        }
    }
    if text.trim().is_empty() {
        text.push_str("# DeepSeek: /ai key <密钥> 设置，/ai <问题> 提问\n");
        text.push_str("base_url=https://api.deepseek.com\n");
    }
    text.push_str(key);
    text.push('=');
    text.push_str(value);
    text.push('\n');
    std::fs::write(path, text)
}

/// `/think`: writes `thinking=true|false`, read on every request.
pub(super) fn write_thinking(on: bool) -> std::io::Result<()> {
    write_setting("thinking", if on { "true" } else { "false" })
}

/// Takes the picked file the next request carries.
pub(super) fn take_attachment() -> Option<Attachment> {
    chat().lock().unwrap().attachment.take()
}

/// Cuts `text` to `limit` characters, saying so.
pub(super) fn clip(text: &str, limit: usize) -> String {
    let text = text.trim();
    let mut out = String::new();
    for (count, ch) in text.chars().enumerate() {
        if count >= limit {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// The content of a message that carries the picked file: an image as OpenAI's image_url block
/// (inline base64), a text file as text under the message.
fn message_content(attachment: &Attachment, text: &str) -> serde_json::Value {
    if attachment.image {
        serde_json::json!([
            { "type": "text", "text": text },
            {
                "type": "image_url",
                "image_url": {
                    "url": format!(
                        "data:{};base64,{}",
                        mime_of(&attachment.name).unwrap_or("image/png"),
                        base64(&attachment.data)
                    )
                }
            }
        ])
    } else {
        let body = String::from_utf8_lossy(&attachment.data);
        serde_json::json!(format!(
            "{text}\n\n附件 {} 的内容：\n{}",
            attachment.name,
            clip(&body, 20_000)
        ))
    }
}

/// The request body: the system prompt, then the conversation.
fn body(
    config: &Config,
    messages: &[(String, String)],
    max_tokens: u32,
    attachment: Option<&Attachment>,
) -> Vec<u8> {
    let mut chat = vec![serde_json::json!({ "role": "system", "content": SYSTEM })];
    let last = messages.len().saturating_sub(1);
    for (i, (role, content)) in messages.iter().enumerate() {
        let value = match attachment {
            Some(a) if i == last && role == "user" => {
                serde_json::json!({ "role": role, "content": message_content(a, content) })
            }
            _ => serde_json::json!({ "role": role, "content": content }),
        };
        chat.push(value);
    }
    let mut body = serde_json::json!({
        "model": config.model,
        "messages": chat,
        "stream": false,
        "max_tokens": max_tokens,
        "temperature": 0.7,
    });
    if let Some(thinking) = config.thinking {
        body["thinking"] =
            serde_json::json!({ "type": if thinking { "enabled" } else { "disabled" } });
    }
    serde_json::to_vec(&body).unwrap_or_default()
}

/// One blocking `chat/completions` call, on the worker thread.
pub(super) fn request(
    config: &Config,
    messages: &[(String, String)],
    max_tokens: u32,
    attachment: Option<&Attachment>,
) -> Result<String, String> {
    let url = format!(
        "{}/chat/completions",
        config.base_url.trim_end_matches('/')
    );
    let response = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(360))
        .build()
        .post(&url)
        .set("Content-Type", "application/json")
        .set("Authorization", &format!("Bearer {}", config.api_key))
        .send_bytes(&body(config, messages, max_tokens, attachment));
    let text = match response {
        Ok(response) => response
            .into_string()
            .map_err(|e| format!("读取回复失败: {e}"))?,
        Err(ureq::Error::Status(code, response)) => {
            let detail = response.into_string().unwrap_or_default();
            return Err(format!("返回 {code}: {}", clip(&detail, 160)));
        }
        Err(ureq::Error::Transport(transport)) => return Err(format!("连接失败: {transport}")),
    };
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("回复解析失败: {e}"))?;
    if value["choices"][0]["finish_reason"].as_str() == Some("length") {
        return Err("回答被截断（达到输出上限）".to_string());
    }
    value["choices"][0]["message"]["content"]
        .as_str()
        .map(str::trim)
        .filter(|answer| !answer.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "没有给出回答".to_string())
}

/// Starts the request on its own thread.
fn spawn_request(
    config: Config,
    messages: Vec<(String, String)>,
    attachment: Option<Attachment>,
    sender: Sender<Reply>,
) {
    let worker = sender.clone();
    let spawned = std::thread::Builder::new()
        .name("DeepSeek".into())
        .spawn(move || {
            let reply = match request(&config, &messages, 384_000, attachment.as_ref()) {
                Ok(answer) => Reply {
                    text: answer.clone(),
                    answer: Some(answer),
                },
                Err(problem) => Reply {
                    text: problem,
                    answer: None,
                },
            };
            let _ = worker.send(reply);
        });
    if spawned.is_err() {
        let _ = sender.send(Reply {
            text: "无法创建网络线程".to_string(),
            answer: None,
        });
    }
}

impl crate::game::ClientGame<'_> {
    /// A chat line for the chat history, `Client` so it reads as the client's own.
    pub(super) fn deepseek_say(&mut self, text: Text) {
        let focused = self.client.screen == Screen::Chat;
        self.client.chat_ui.chat.add(
            &self.client.gui.atlas,
            text,
            None,
            ChatSource::Client,
            self.visual_ticks(),
            focused,
        );
    }

    /// A reply's line: the name in aqua, then the text.
    pub(super) fn deepseek_line(prefix: &str, text: &str, color: u32) -> Text {
        Text::literal(prefix)
            .with_color(AQUA)
            .append(Text::untrusted(text).with_color(color))
    }

    /// The chat box's line: `!ai`/`/ai` are ours; anything else is the game's. Returns whether it
    /// was ours, so the caller leaves the message unsent.
    pub(super) fn deepseek_chat_line(&mut self, message: &str) -> bool {
        // `/help` alone lists our commands (the vanilla /help keeps its arguments and others).
        if message == "/help" || message == "!help" {
            self.deepseek_help();
            return true;
        }
        // `/model <name>`: shows or sets the model every request uses.
        if let Some(rest) = message
            .strip_prefix("/model")
            .or_else(|| message.strip_prefix("!model"))
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.deepseek_model(rest.trim());
            return true;
        }
        // `/think [true|false]`: the model's thinking mode.
        if let Some(rest) = message
            .strip_prefix("/think")
            .or_else(|| message.strip_prefix("!think"))
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.deepseek_think(rest.trim());
            return true;
        }
        // `/pixelartmodel [宽] [高]` / `/pxm`: the model picks any block for each cell of the grid.
        if let Some(rest) = message
            .strip_prefix("/pixelartmodel")
            .or_else(|| message.strip_prefix("!pixelartmodel"))
            .or_else(|| message.strip_prefix("/pxm"))
            .or_else(|| message.strip_prefix("!pxm"))
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.deepseek_pixelart_model(rest.trim());
            return true;
        }
        // `/pixelart [宽] [高]` / `/px`: the attached image becomes a wall of blocks in front of you.
        if let Some(rest) = message
            .strip_prefix("/pixelart")
            .or_else(|| message.strip_prefix("!pixelart"))
            .or_else(|| message.strip_prefix("/px"))
            .or_else(|| message.strip_prefix("!px"))
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.deepseek_pixelart(rest.trim());
            return true;
        }
        // `/tick <1..=10>`: the ticks between two /build commands. A non-number is left to the
        // game's own /tick (freeze, step, rate...).
        if let Some(rest) = message
            .strip_prefix("/tick")
            .or_else(|| message.strip_prefix("!tick"))
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            let arg = rest.trim();
            if arg.is_empty() || arg.parse::<u64>().is_ok_and(|v| (1..=10).contains(&v)) {
                self.deepseek_tick_gap(arg);
                return true;
            }
        }
        // `/batch <1..=128>`: how many /build commands go out per tick (`/bitch` accepted too).
        if let Some(rest) = message
            .strip_prefix("/batch")
            .or_else(|| message.strip_prefix("!batch"))
            .or_else(|| message.strip_prefix("/bitch"))
            .or_else(|| message.strip_prefix("!bitch"))
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.deepseek_batch(rest.trim());
            return true;
        }
        // `/file`: the picker for the next request; `/file clear` drops what is attached.
        if let Some(rest) = message
            .strip_prefix("/file")
            .or_else(|| message.strip_prefix("!file"))
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.deepseek_file(rest.trim());
            return true;
        }
        let rest = match message {
            "!ai" | "/ai" => "",
            _ => match PREFIXES
                .iter()
                .find_map(|prefix| message.strip_prefix(*prefix))
            {
                Some(rest) => rest,
                None => return false,
            },
        };
        let rest = rest.trim();
        if rest.is_empty() {
            self.deepseek_usage();
            return true;
        }
        if let Some(key) = rest
            .strip_prefix("key ")
            .or_else(|| rest.strip_prefix("key="))
        {
            self.deepseek_set_key(key.trim());
            return true;
        }
        if rest == "key" {
            let configured = !read_config().api_key.trim().is_empty();
            let text = if configured {
                "密钥已设置。发送 !ai <问题> 提问。"
            } else {
                "还没有密钥：/ai key <你的 DeepSeek API Key>"
            };
            self.deepseek_say(Self::deepseek_line("[DeepSeek] ", text, YELLOW));
            return true;
        }
        self.deepseek_ask(rest);
        true
    }

    /// `/help`: every command of ours, one chat line each. Any new command must get a line
    /// here in the same change.
    fn deepseek_help(&mut self) {
        const LINES: [&str; 11] = [
            "/ai <问题> — 问 DeepSeek（回答进聊天）；/ai key <密钥> 设置",
            "/model [名字] — 查看或切换模型，默认 deepseek-flash",
            "/think [true|false] — 查看或开关思考模式",
            "/file — 选一个文件（图片/文本），附给下一次 /ai 或 /build；/file clear 清除",
            "/build <描述> — 让模型规划并建造（需要作弊/OP）",
            "/tick [1~10] — 查询或设置施工时两条命令间的 tick 数",
            "/batch [1~128] — 每 tick 发几条建造命令（默认 1，/bitch 也行）",
            "/pixelart [宽] [高] — 把图片砌成 16 色混凝土像素墙（别名 /px）",
            "/pixelartmodel [宽] [高] — 让模型逐格挑任意方块（别名 /pxm）",
            "/help — 这个列表",
            "配置在游戏文件夹的 deepseek.txt：api_key / model / base_url / thinking / tick / batch",
        ];
        for line in LINES {
            self.deepseek_say(Self::deepseek_line("[帮助] ", line, YELLOW));
        }
    }

    /// The usage line, with where the settings are read from.
    fn deepseek_usage(&mut self) {
        let text = format!(
            "!ai <问题> · /ai key <密钥> · /model <模型> · /think [true|false] · /file · /tick [1~10] · /batch [1~128] · 配置: {}",
            settings_path().display()
        );
        self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, YELLOW));
    }

    /// `/model <name>`: the model every request reads from `deepseek.txt`.
    fn deepseek_model(&mut self, name: &str) {
        if name.is_empty() {
            let current = read_config().model;
            let text = format!("当前模型：{current} · 用法：/model deepseek-flash");
            self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, YELLOW));
            return;
        }
        if name.len() > 64
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            let text = "模型名只能用字母、数字和 - _ .";
            self.deepseek_say(Self::deepseek_line("[DeepSeek] ", text, RED));
            return;
        }
        let text = match write_model(name) {
            Ok(()) => format!("模型已设为 {name}"),
            Err(e) => format!("保存失败: {e}"),
        };
        let color = if text.starts_with("模型已设") { GRAY } else { RED };
        self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, color));
    }

    /// `/think [true|false]`: shows or sets the model's thinking mode (deepseek-flash turns it on
    /// by default; `/think false` sends `{"thinking":{"type":"disabled"}}`).
    fn deepseek_think(&mut self, arg: &str) {
        if arg.is_empty() {
            let state = match read_config().thinking {
                Some(true) => "思考模式：开",
                Some(false) => "思考模式：关",
                None => "思考模式：未设置（API 默认开）",
            };
            let text = format!("{state} · 用法：/think true|false");
            self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, YELLOW));
            return;
        }
        let on = match arg {
            "true" | "on" | "enabled" | "1" => true,
            "false" | "off" | "disabled" | "0" => false,
            _ => {
                let text = "用法：/think true|false";
                self.deepseek_say(Self::deepseek_line("[DeepSeek] ", text, YELLOW));
                return;
            }
        };
        let text = match write_thinking(on) {
            Ok(()) => format!("思考模式已{}", if on { "开启" } else { "关闭" }),
            Err(e) => format!("保存失败: {e}"),
        };
        let color = if text.starts_with("思考模式已") { GRAY } else { RED };
        self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, color));
    }

    /// `/pixelartmodel [宽] [高]` (or `/pxm`): the model picks any block per cell of the image's
    /// grid (not just the 16 concrete colours), and the client cuts the grid and places the wall.
    fn deepseek_pixelart_model(&mut self, arg: &str) {
        if super::deepseek_build::busy() || pxm().lock().unwrap().is_some() {
            let text = "还在施工或等模型，稍等";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, YELLOW));
            return;
        }
        let Some(attachment) = take_attachment() else {
            let text = "先用 /file 选一张图片，再 /pxm 32";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, YELLOW));
            return;
        };
        if !attachment.image {
            let text = "附加的不是图片：先用 /file 选一张图片";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, YELLOW));
            return;
        }
        let mut numbers = arg.split_whitespace().filter_map(|s| s.parse::<u32>().ok());
        let width = numbers.next().unwrap_or(32).clamp(1, 64);
        let height_wanted = numbers.next().map(|h| h.clamp(1, 256));
        let Some(player) = self.common.player.as_ref() else {
            let text = "还没进入世界";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, RED));
            return;
        };
        let px = player.position.x.floor() as i32;
        let py = player.position.y.floor() as i32;
        let pz = player.position.z.floor() as i32;
        let yaw = player.yaw;
        let Ok(decoded) = image::load_from_memory(&attachment.data) else {
            let text = "图片解码失败（支持 png/jpeg/webp/gif）";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, RED));
            return;
        };
        let rgba = decoded.to_rgba8();
        let (sw, sh) = rgba.dimensions();
        if sw == 0 || sh == 0 {
            let text = "图片是空的";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, RED));
            return;
        }
        let height = height_wanted.unwrap_or_else(|| {
            ((f64::from(width) * f64::from(sh) / f64::from(sw)).round() as i64)
                .clamp(1, 256) as u32
        });
        let resized = image::imageops::resize(
            &rgba,
            width,
            height,
            image::imageops::FilterType::Triangle,
        );
        let mut grid = String::new();
        for row in 0..height {
            for col in 0..width {
                let p = resized.get_pixel(col, row).0;
                grid.push_str(&format!("#{:02x}{:02x}{:02x} ", p[0], p[1], p[2]));
            }
            grid.push('\n');
        }
        let quadrant = ((yaw / 90.0).round() as i32).rem_euclid(4);
        let (fx, fz, rx, rz) = match quadrant {
            0 => (0, 1, -1, 0),
            1 => (-1, 0, 0, -1),
            2 => (0, -1, 1, 0),
            _ => (1, 0, 0, 1),
        };
        let cx = px + fx * 2;
        let cz = pz + fz * 2;
        let text = format!(
            "你在玩《我的世界》。把这张图转成一面方块墙。图片已缩成 {width} 列 × {height} 行的网格，\
             每格的平均颜色如下（第 1 行在最上面，每行从左到右）：\n{grid}\
             只输出一个 JSON 二维数组：{height} 行，每行 {width} 个方块 id 字符串。\
             可以用任何方块（石头、木头、羊毛、混凝土、陶瓦、染色玻璃…）来贴近颜色。\
             只输出数组，不要解释、不要 Markdown。"
        );
        let config = read_config();
        if config.api_key.trim().is_empty() {
            let msg = "还没有密钥：先 /ai key <你的 DeepSeek API Key>";
            self.deepseek_say(Self::deepseek_line("[像素画] ", msg, YELLOW));
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("DeepSeek pixel".into())
            .spawn(move || {
                let mut messages = vec![("user".to_string(), text)];
                let mut retried = false;
                let result = loop {
                    let reply = match request(&config, &messages, 384_000, Some(&attachment)) {
                        Ok(reply) => reply,
                        Err(e) => break Err(e),
                    };
                    match parse_grid(&reply, width, height) {
                        Ok(grid) => break Ok(grid),
                        Err(e) if !retried && e.starts_with("尺寸不对") => {
                            retried = true;
                            // Let it see its own previous grid and correct that one.
                            messages.push(("assistant".to_string(), reply.clone()));
                            messages.push((
                                "user".to_string(),
                                format!(
                                    "你上一版的输出有问题：{e}。请在这个版本的基础上修正，输出恰好 {height} 行、每行恰好 {width} 个方块 id 的 JSON 二维数组，不要省略任何行，不要解释。"
                                ),
                            ));
                        }
                        Err(e) => break Err(e),
                    }
                };
                let _ = sender.send(result);
            });
        if spawned.is_err() {
            let msg = "无法创建网络线程";
            self.deepseek_say(Self::deepseek_line("[像素画] ", msg, RED));
            return;
        }
        *pxm().lock().unwrap() = Some(PxmPending {
            receiver,
            cx,
            cz,
            py,
            rx,
            rz,
            width,
            height,
        });
        let msg = format!("让模型按 {width}×{height} 的网格挑方块（可能较慢，可用 /think false 加速）");
        self.deepseek_say(Self::deepseek_line("[像素画] ", &msg, GRAY));
    }

    /// Takes a finished `/pxm` grid and queues its wall.
    fn deepseek_pxm_tick(&mut self) {
        let received = {
            let slot = pxm().lock().unwrap();
            slot.as_ref().map(|p| p.receiver.try_recv())
        };
        let finished = match received {
            Some(Ok(result)) => pxm().lock().unwrap().take().map(|p| (result, p)),
            Some(Err(mpsc::TryRecvError::Disconnected)) => pxm()
                .lock()
                .unwrap()
                .take()
                .map(|p| (Err("模型线程断了".to_string()), p)),
            _ => None,
        };
        let Some((result, pending)) = finished else {
            return;
        };
        match result {
            Ok(grid) => {
                let commands = wall_commands(&grid, pending.cx, pending.cz, pending.py, pending.rx, pending.rz);
                let count = commands.len();
                if super::deepseek_build::enqueue_commands(self.common.ticks, commands) {
                    self.silence_feedback();
                    let text = format!(
                        "像素画（模型）{}×{}，共 {count} 条命令，开始施工",
                        pending.width, pending.height
                    );
                    self.deepseek_say(Self::deepseek_line("[像素画] ", &text, GRAY));
                } else {
                    let text = "还在施工，等这一轮做完";
                    self.deepseek_say(Self::deepseek_line("[像素画] ", text, YELLOW));
                }
            }
            Err(problem) => {
                let text = format!("没能生成像素画：{}", clip(&problem, 200));
                self.deepseek_say(Self::deepseek_line("[像素画] ", &text, RED));
            }
        }
    }

    /// `/pixelart [宽] [高]` (or `/px`): the attached image becomes a wall of concrete blocks in
    /// front of the player. The client does the grid, the palette match and the coordinates.
    fn deepseek_pixelart(&mut self, arg: &str) {
        if super::deepseek_build::busy() {
            let text = "还在施工，等这一轮做完";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, YELLOW));
            return;
        }
        let Some(attachment) = take_attachment() else {
            let text = "先用 /file 选一张图片，再 /pixelart 32";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, YELLOW));
            return;
        };
        if !attachment.image {
            let text = "附加的不是图片：先用 /file 选一张图片";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, YELLOW));
            return;
        }
        let mut numbers = arg.split_whitespace().filter_map(|s| s.parse::<u32>().ok());
        let width = numbers.next().unwrap_or(32).clamp(1, 128);
        let height_wanted = numbers.next().map(|h| h.clamp(1, 256));
        let Some(player) = self.common.player.as_ref() else {
            let text = "还没进入世界";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, RED));
            return;
        };
        let px = player.position.x.floor() as i32;
        let py = player.position.y.floor() as i32;
        let pz = player.position.z.floor() as i32;
        let yaw = player.yaw;
        let Ok(decoded) = image::load_from_memory(&attachment.data) else {
            let text = "图片解码失败（支持 png/jpeg/webp/gif）";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, RED));
            return;
        };
        let rgba = decoded.to_rgba8();
        let (sw, sh) = rgba.dimensions();
        if sw == 0 || sh == 0 {
            let text = "图片是空的";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, RED));
            return;
        }
        let height = height_wanted.unwrap_or_else(|| {
            ((f64::from(width) * f64::from(sh) / f64::from(sw)).round() as i64)
                .clamp(1, 256) as u32
        });
        let resized = image::imageops::resize(
            &rgba,
            width,
            height,
            image::imageops::FilterType::Triangle,
        );
        // The wall stands 2 blocks in front of the player, along the side (`right`) axis; rows
        // go up from the feet.
        let quadrant = ((yaw / 90.0).round() as i32).rem_euclid(4);
        let (fx, fz, rx, rz) = match quadrant {
            0 => (0, 1, -1, 0),
            1 => (-1, 0, 0, -1),
            2 => (0, -1, 1, 0),
            _ => (1, 0, 0, 1),
        };
        let cx = px + fx * 2;
        let cz = pz + fz * 2;
        let mut commands = Vec::new();
        for row in 0..height {
            let y = py + (height as i32 - 1 - row as i32);
            let mut col = 0;
            while col < width {
                let p = resized.get_pixel(col, row).0;
                let block = nearest_block(p[0], p[1], p[2]);
                let start = col;
                col += 1;
                while col < width {
                    let q = resized.get_pixel(col, row).0;
                    if nearest_block(q[0], q[1], q[2]) != block {
                        break;
                    }
                    col += 1;
                }
                let off1 = start as i32 - width as i32 / 2;
                let off2 = (col - 1) as i32 - width as i32 / 2;
                commands.push(format!(
                    "fill {} {} {} {} {} {} {}",
                    cx + rx * off1,
                    y,
                    cz + rz * off1,
                    cx + rx * off2,
                    y,
                    cz + rz * off2,
                    block
                ));
            }
        }
        let count = commands.len();
        if !super::deepseek_build::enqueue_commands(self.common.ticks, commands) {
            let text = "还在施工，等这一轮做完";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, YELLOW));
            return;
        }
        self.silence_feedback();
        let text = format!("像素画 {width}×{height}，共 {count} 条命令，开始施工");
        self.deepseek_say(Self::deepseek_line("[像素画] ", &text, GRAY));
    }

    /// `/tick [1..=10]`: shows or sets the ticks between two `/build` commands.
    fn deepseek_tick_gap(&mut self, arg: &str) {
        if arg.is_empty() {
            let gap = tick_gap();
            let text = format!(
                "发送间隔：{gap} tick（约 {} 条/秒）· 用法：/tick 1~10",
                20 / gap.max(1)
            );
            self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, YELLOW));
            return;
        }
        let value = arg.parse::<u64>().unwrap_or(2).clamp(1, 10);
        let text = match set_tick_gap(value) {
            Ok(()) => format!("发送间隔已设为 {value} tick"),
            Err(e) => format!("保存失败: {e}"),
        };
        let color = if text.starts_with("发送间隔已设") { GRAY } else { RED };
        self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, color));
    }

    /// `/batch [1..=128]`: shows or sets how many build commands are sent each tick.
    fn deepseek_batch(&mut self, arg: &str) {
        if arg.is_empty() {
            let n = batch_size();
            let text = format!("每 tick 发 {n} 条命令 · 用法：/batch 1~128");
            self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, YELLOW));
            return;
        }
        let value = arg.parse::<u64>().unwrap_or(1).clamp(1, 128);
        let text = match set_batch_size(value) {
            Ok(()) => format!("每 tick 发 {value} 条命令"),
            Err(e) => format!("保存失败: {e}"),
        };
        let color = if text.starts_with("每 tick 发") { GRAY } else { RED };
        self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, color));
    }

    /// `/file`: the system's picker for the next request; `/file clear` drops what is attached.
    fn deepseek_file(&mut self, arg: &str) {
        if arg == "clear" {
            let had = take_attachment().is_some();
            let text = if had { "已清除附件" } else { "没有附件" };
            self.deepseek_say(Self::deepseek_line("[DeepSeek] ", text, YELLOW));
            return;
        }
        if !arg.is_empty() {
            let text = "用法：/file（选文件），/file clear（清除）";
            self.deepseek_say(Self::deepseek_line("[DeepSeek] ", text, YELLOW));
            return;
        }
        if sunrise_client::platform::pick_file_for_deepseek() {
            let text = "请在文件管理器里选一个文件（图片或文本）";
            self.deepseek_say(Self::deepseek_line("[DeepSeek] ", text, GRAY));
        } else {
            let text = "这台设备打不开文件选择器";
            self.deepseek_say(Self::deepseek_line("[DeepSeek] ", text, RED));
        }
    }

    /// `/ai key <key>`: writes the key beside `options.txt`.
    fn deepseek_set_key(&mut self, key: &str) {
        let text = if key.is_empty() {
            "密钥是空的：/ai key <你的 DeepSeek API Key>".to_string()
        } else if key.len() < 16 {
            "这不像一个 API Key（太短了）".to_string()
        } else {
            match write_api_key(key) {
                Ok(()) => format!("密钥已保存到 {}", settings_path().display()),
                Err(e) => format!("保存失败: {e}"),
            }
        };
        let color = if text.starts_with("密钥已保存") {
            GRAY
        } else {
            RED
        };
        self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, color));
    }

    /// One question, sent to the worker thread.
    fn deepseek_ask(&mut self, prompt: &str) {
        let config = read_config();
        if config.api_key.trim().is_empty() {
            let text = "还没有配置密钥。发送 /ai key <你的 DeepSeek API Key> 设置一次即可。";
            self.deepseek_say(Self::deepseek_line("[DeepSeek] ", text, YELLOW));
            return;
        }
        self.deepseek_say(Self::deepseek_line(
            "[DeepSeek] 问: ",
            &clip(prompt, 80),
            GRAY,
        ));
        let (messages, sender, busy) = {
            let mut chat = chat().lock().unwrap();
            if chat.pending {
                (Vec::new(), chat.sender.clone(), true)
            } else {
                chat.pending = true;
                chat.history
                    .push(("user".to_string(), prompt.to_string()));
                (chat.history.clone(), chat.sender.clone(), false)
            }
        };
        if busy {
            self.deepseek_say(Self::deepseek_line(
                "[DeepSeek] ",
                "上一个问题还在回答，稍等一下。",
                YELLOW,
            ));
            return;
        }
        let attachment = take_attachment();
        spawn_request(config, messages, attachment, sender);
    }

    /// A file the picker left in `private/deepseek-attach`: read it as the next request's
    /// attachment. The picker copies it there on Android (`StarlingActivity.onActivityResult`).
    fn deepseek_attachments(&mut self) {
        let dir = sunrise_level::logging::private_home().join("deepseek-attach");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
            else {
                continue;
            };
            if !path.is_file() || name.ends_with(".part") {
                continue;
            }
            let data = match std::fs::read(&path) {
                Ok(data) => data,
                Err(_) => {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
            };
            let _ = std::fs::remove_file(&path);
            if data.len() > 9_000_000 {
                let text = format!("{name} 太大了（最大 9 MB）");
                self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, RED));
                continue;
            }
            let image = mime_of(&name).is_some();
            if !image && std::str::from_utf8(&data).is_err() {
                let text = format!("{name} 不是图片也不是文本，发不了");
                self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, RED));
                continue;
            }
            let kb = data.len().div_ceil(1024);
            {
                let mut chat = chat().lock().unwrap();
                chat.attachment = Some(Attachment {
                    name: name.clone(),
                    image,
                    data,
                });
            }
            let text = format!("已附加：{name}（{kb} KB）——接着发送 /ai 或 /build");
            self.deepseek_say(Self::deepseek_line("[DeepSeek] ", &text, YELLOW));
        }
    }

    /// Collects a finished answer on the game thread and shows it. Called from `Game::tick` for a
    /// game under a server (`remote` set), which the window always is.
    pub(super) fn deepseek_tick(&mut self) {
        self.deepseek_attachments();
        self.deepseek_pxm_tick();
        let mut finished: Vec<Reply> = Vec::new();
        {
            let mut chat = chat().lock().unwrap();
            while let Ok(reply) = chat.receiver.try_recv() {
                chat.pending = false;
                if let Some(answer) = &reply.answer {
                    chat.history.push(("assistant".to_string(), answer.clone()));
                }
                finished.push(reply);
            }
            let overflow = chat.history.len().saturating_sub(HISTORY_LIMIT);
            if overflow > 0 {
                chat.history.drain(..overflow);
            }
        }
        for reply in finished {
            let Reply { text, answer } = reply;
            let line = if answer.is_some() {
                Self::deepseek_line("[DeepSeek] ", &clip(&text, ANSWER_LIMIT), WHITE)
            } else {
                Self::deepseek_line("[DeepSeek] ", &text, RED)
            };
            self.deepseek_say(line);
        }
    }
}
