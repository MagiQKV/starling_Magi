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
const SYSTEM: &str = "你是《我的世界》里的助手。用中文回答，简洁直接，最多三行，每行不超过一百个字。不要使用 Markdown。";

/// The answer's longest showing length; the chat is one line a message.
const ANSWER_LIMIT: usize = 600;

/// The conversation kept for context: the newest messages, the system prompt is added per request.
const HISTORY_LIMIT: usize = 20;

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
    /// The files the next request carries (picked images or text files), in the order picked.
    attachment: Vec<Attachment>,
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
            attachment: Vec::new(),
        })
    })
}

/// The DeepSeek connection settings.
#[derive(Clone)]
pub(super) struct Config {
    /// The interface picked by /provider (`deepseek`, `openai`, or a relay's name).
    pub(super) provider: String,
    pub(super) api_key: String,
    pub(super) model: String,
    pub(super) base_url: String,
    /// The thinking-mode switch written by /think; None leaves the API's default (on).
    pub(super) thinking: Option<bool>,
    /// The ticks between two build commands written by /tick, 1..=10; None leaves 2.
    pub(super) tick: Option<u64>,
    /// The build commands sent per tick written by /batch, 1..=128; None leaves 1.
    pub(super) batch: Option<u64>,
    /// Whether /build carries the surroundings scan (/autoscan).
    pub(super) scan: bool,
    /// The scan's horizontal radius (1..=128), blocks below and above the player's feet.
    pub(super) scan_radius: i32,
    pub(super) scan_down: i32,
    pub(super) scan_up: i32,
}

/// `deepseek.txt` in the game folder.
fn settings_path() -> PathBuf {
    sunrise_level::logging::player_dir().join("deepseek.txt")
}

/// The default interface address of a provider name.
fn default_base_url(provider: &str) -> &'static str {
    match provider {
        "openai" => "https://api.openai.com/v1",
        _ => "https://api.deepseek.com",
    }
}

/// The default model of a provider name.
fn default_model(provider: &str) -> &'static str {
    match provider {
        "openai" => "gpt-4o-mini",
        _ => "deepseek-flash",
    }
}

/// The settings from the file, with the environment's key under it. Bare keys (`api_key`,
/// `model`, `base_url`, `thinking`) are the `deepseek` provider's, so an old file keeps working;
/// another provider's are `<名字>.api_key` and so on.
pub(super) fn read_config() -> Config {
    let mut provider = String::from("deepseek");
    let mut values: Vec<(String, String)> = Vec::new();
    if let Ok(text) = std::fs::read_to_string(settings_path()) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let (key, value) = (key.trim().to_string(), value.trim().to_string());
            if key == "provider" {
                if !value.is_empty() {
                    provider = value;
                }
            } else {
                values.push((key, value));
            }
        }
    }
    let field = |name: &str| -> Option<String> {
        let named = format!("{provider}.{name}");
        let found = values
            .iter()
            .rev()
            .find(|(key, _)| key == &named)
            .or_else(|| {
                if provider == "deepseek" {
                    values.iter().rev().find(|(key, _)| key == name)
                } else {
                    None
                }
            });
        found.map(|(_, value)| value.clone())
    };
    let mut config = Config {
        provider: provider.clone(),
        api_key: match provider.as_str() {
            "openai" => std::env::var("OPENAI_API_KEY").unwrap_or_default(),
            _ => std::env::var("DEEPSEEK_API_KEY").unwrap_or_default(),
        },
        model: default_model(&provider).to_string(),
        base_url: default_base_url(&provider).to_string(),
        thinking: None,
        tick: None,
        batch: None,
        scan: false,
        scan_radius: 8,
        scan_down: 2,
        scan_up: 24,
    };
    if let Some(value) = field("api_key").filter(|value| !value.is_empty()) {
        config.api_key = value;
    }
    if let Some(value) = field("model").filter(|value| !value.is_empty()) {
        config.model = value;
    }
    if let Some(value) = field("base_url").filter(|value| !value.is_empty()) {
        config.base_url = value;
    }
    if let Some(value) = field("thinking") {
        config.thinking = match value.as_str() {
            "true" | "on" | "enabled" | "1" => Some(true),
            "false" | "off" | "disabled" | "0" => Some(false),
            _ => None,
        };
    }
    config.tick = values
        .iter()
        .rev()
        .find(|(key, _)| key == "tick")
        .and_then(|(_, value)| value.parse::<u64>().ok())
        .filter(|value| (1..=10).contains(value));
    config.batch = values
        .iter()
        .rev()
        .find(|(key, _)| key == "batch")
        .and_then(|(_, value)| value.parse::<u64>().ok())
        .filter(|value| (1..=128).contains(value));
    config.scan = values
        .iter()
        .rev()
        .find(|(key, _)| key == "scan")
        .map(|(_, value)| !matches!(value.as_str(), "false" | "off" | "0" | "disabled"))
        .unwrap_or(false);
    config.scan_radius = scan_number(&values, "scan_radius", 1, 128, 8);
    config.scan_down = scan_number(&values, "scan_down", 0, 32, 2);
    config.scan_up = scan_number(&values, "scan_up", 0, 64, 24);
    config
}

/// One of the scan's numbers from the file, inside `min..=max` and `default` when absent.
fn scan_number(values: &[(String, String)], key: &str, min: i32, max: i32, default: i32) -> i32 {
    values
        .iter()
        .rev()
        .find(|(name, _)| name == key)
        .and_then(|(_, value)| value.parse::<i32>().ok())
        .filter(|value| (min..=max).contains(value))
        .unwrap_or(default)
}

/// The setting key of a provider's field: `deepseek` keeps the bare names old files use.
fn provider_field(provider: &str, field: &str) -> String {
    if provider == "deepseek" {
        field.to_string()
    } else {
        format!("{provider}.{field}")
    }
}

/// `/provider <name>`: switches the active interface.
pub(super) fn write_provider(name: &str) -> std::io::Result<()> {
    write_setting("provider", name)
}

/// The interfaces named in `/provider`: the two built-ins, the active one, and any a `<名字>.`
/// setting in the file mentions.
fn provider_names() -> Vec<String> {
    let mut names = vec!["deepseek".to_string(), "openai".to_string()];
    if let Ok(text) = std::fs::read_to_string(settings_path()) {
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let Some((key, _)) = line.split_once('=') else {
                continue;
            };
            if key.trim() == "provider" {
                continue;
            }
            if let Some((prefix, _)) = key.trim().split_once('.')
                && !prefix.is_empty()
                && !names.iter().any(|name| name == prefix)
            {
                names.push(prefix.to_string());
            }
        }
    }
    let active = read_config().provider;
    if !names.iter().any(|name| name == &active) {
        names.push(active);
    }
    names
}

/// Keeps the file's other lines and writes the key, so `/ai key` works without a file manager.
fn write_api_key(key: &str) -> std::io::Result<()> {
    let provider = read_config().provider;
    write_setting(&provider_field(&provider, "api_key"), key)
}

/// `/model <name>`: writes the current provider's model, read again on every request, so a change
/// needs no restart.
pub(super) fn write_model(model: &str) -> std::io::Result<()> {
    let provider = read_config().provider;
    write_setting(&provider_field(&provider, "model"), model)
}

/// `/baseurl <url>`: writes the current provider's interface address.
fn write_base_url(url: &str) -> std::io::Result<()> {
    let provider = read_config().provider;
    write_setting(&provider_field(&provider, "base_url"), url)
}

/// `/autoscan`: whether /build carries the surroundings scan.
pub(super) fn write_scan(on: bool) -> std::io::Result<()> {
    write_setting("scan", if on { "true" } else { "false" })
}

/// `/autoscan` parameters: the radius, the blocks below and the blocks above the feet.
pub(super) fn write_scan_range(radius: i32, down: i32, up: i32) -> std::io::Result<()> {
    write_setting("scan_radius", &radius.to_string())?;
    write_setting("scan_down", &down.to_string())?;
    write_setting("scan_up", &up.to_string())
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
        text.push_str("# AI: /ai key <密钥> 设置，/ai <问题> 提问\n");
    }
    text.push_str(key);
    text.push('=');
    text.push_str(value);
    text.push('\n');
    std::fs::write(path, text)
}

/// `/think`: writes the current provider's `thinking=true|false`, read on every request.
pub(super) fn write_thinking(on: bool) -> std::io::Result<()> {
    let provider = read_config().provider;
    write_setting(
        &provider_field(&provider, "thinking"),
        if on { "true" } else { "false" },
    )
}

/// Takes the picked file the next request carries.
/// Takes every attached file, leaving none for later requests.
pub(super) fn take_attachments() -> Vec<Attachment> {
    std::mem::take(&mut chat().lock().unwrap().attachment)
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

/// The content of a message that carries the picked files: text files append their text under the
/// message, each image becomes an OpenAI image_url block (inline base64).
fn message_content(attachments: &[Attachment], text: &str) -> serde_json::Value {
    let mut text = text.to_string();
    let mut images: Vec<&Attachment> = Vec::new();
    for attachment in attachments {
        if attachment.image {
            images.push(attachment);
        } else {
            let body = String::from_utf8_lossy(&attachment.data);
            text.push_str(&format!(
                "\n\n附件 {} 的内容：\n{}",
                attachment.name,
                clip(&body, 20_000)
            ));
        }
    }
    if images.is_empty() {
        return serde_json::json!(text);
    }
    let mut content = vec![serde_json::json!({ "type": "text", "text": text })];
    for image in images {
        content.push(serde_json::json!({
            "type": "image_url",
            "image_url": {
                "url": format!(
                    "data:{};base64,{}",
                    mime_of(&image.name).unwrap_or("image/png"),
                    base64(&image.data)
                )
            }
        }));
    }
    serde_json::Value::Array(content)
}

/// The request body: the system prompt, then the conversation.
fn body(
    config: &Config,
    messages: &[(String, String)],
    max_tokens: u32,
    attachments: &[Attachment],
    context: Option<&str>,
) -> serde_json::Value {
    let system = match context {
        Some(extra) if !extra.is_empty() => format!("{SYSTEM}\n\n{extra}"),
        _ => SYSTEM.to_string(),
    };
    let mut chat = vec![serde_json::json!({ "role": "system", "content": system })];
    let last = messages.len().saturating_sub(1);
    for (i, (role, content)) in messages.iter().enumerate() {
        let value = if i == last && role == "user" && !attachments.is_empty() {
            serde_json::json!({
                "role": role,
                "content": message_content(attachments, content)
            })
        } else {
            serde_json::json!({ "role": role, "content": content })
        };
        chat.push(value);
    }
    let mut body = serde_json::json!({
        "model": config.model,
        "messages": chat,
        "stream": true,
        "max_tokens": max_tokens,
        "temperature": 0.7,
    });
    // DeepSeek's own parameter: another interface (OpenAI, a relay) may refuse it.
    if let Some(thinking) = config.thinking
        && (config.provider == "deepseek"
            || config.base_url.to_ascii_lowercase().contains("deepseek"))
    {
        body["thinking"] =
            serde_json::json!({ "type": if thinking { "enabled" } else { "disabled" } });
    }
    body
}

/// A 400 that names one of the parameters this client adds: drop it (or, for `max_tokens` on a
/// model that wants `max_completion_tokens`, rename it) so the call is tried once more. Interfaces
/// differ over exactly these.
fn relax(payload: &mut serde_json::Value, detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    let Some(object) = payload.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    if lower.contains("max_completion_tokens") {
        if let Some(value) = object.remove("max_tokens") {
            object.insert("max_completion_tokens".to_string(), value);
            changed = true;
        } else if object.remove("max_completion_tokens").is_some() {
            changed = true;
        }
    } else if lower.contains("max_tokens") && object.remove("max_tokens").is_some() {
        changed = true;
    }
    for key in ["temperature", "thinking"] {
        if lower.contains(key) && object.remove(key).is_some() {
            changed = true;
        }
    }
    changed
}

/// Reads an OpenAI-style SSE stream (`data: {...}` lines), joining the answer's content. A stream
/// keeps the connection fed while the model writes: relays drop a silent request after minutes
/// (the `504 timeout` of a long `/build`).
fn read_stream(response: ureq::Response) -> Result<String, String> {
    use std::io::BufRead;
    let reader = std::io::BufReader::new(response.into_reader());
    let mut answer = String::new();
    let mut finish = None;
    for line in reader.lines() {
        let line = line.map_err(|e| format!("读取回复失败: {e}"))?;
        let Some(data) = line.strip_prefix("data:") else {
            // Blank lines, comments (": keep-alive") and "event:" lines.
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            break;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        if let Some(error) = value.get("error") {
            let detail = error["message"]
                .as_str()
                .or_else(|| error.as_str())
                .unwrap_or("");
            return Err(format!("接口报错：{}", detail.trim()));
        }
        if let Some(reason) = value["choices"][0]["finish_reason"].as_str() {
            finish = Some(reason.to_string());
        }
        if let Some(part) = value["choices"][0]["delta"]["content"].as_str() {
            answer.push_str(part);
        }
    }
    if finish.as_deref() == Some("length") {
        return Err("回答被截断（达到输出上限）".to_string());
    }
    let answer = answer.trim();
    if answer.is_empty() {
        return Err("没有给出回答".to_string());
    }
    Ok(answer.to_string())
}

/// One blocking `chat/completions` call, on the worker thread.
pub(super) fn request(
    config: &Config,
    messages: &[(String, String)],
    max_tokens: u32,
    attachments: &[Attachment],
    context: Option<&str>,
) -> Result<String, String> {
    let url = format!(
        "{}/chat/completions",
        config.base_url.trim_end_matches('/')
    );
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(360))
        .build();
    let mut payload = body(config, messages, max_tokens, attachments, context);
    let mut relax_left = 2;
    // A relay may close a connection (an idle read timeout while the model thinks) or answer
    // 5xx under load: the same call is tried again, twice, before the error is the player's.
    let mut retries_left = 2;
    let text = loop {
        let response = agent
            .post(&url)
            .set("Content-Type", "application/json")
            .set("Authorization", &format!("Bearer {}", config.api_key))
            .send_string(&payload.to_string());
        match response {
            Ok(response) => {
                let kind = response
                    .header("content-type")
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if kind.contains("text/event-stream") {
                    match read_stream(response) {
                        Ok(answer) => return Ok(answer),
                        Err(problem) => {
                            if problem.starts_with("读取回复失败") && retries_left > 0 {
                                retries_left -= 1;
                                std::thread::sleep(Duration::from_secs(2));
                                continue;
                            }
                            return Err(problem);
                        }
                    }
                }
                match response.into_string() {
                    Ok(text) => break text,
                    Err(e) => {
                        if retries_left > 0 {
                            retries_left -= 1;
                            std::thread::sleep(Duration::from_secs(2));
                            continue;
                        }
                        return Err(format!("读取回复失败: {e}"));
                    }
                }
            }
            Err(ureq::Error::Status(code, response)) => {
                let detail = response.into_string().unwrap_or_default();
                if code == 400 && relax_left > 0 && relax(&mut payload, &detail) {
                    relax_left -= 1;
                    continue;
                }
                if (500..=599).contains(&code) && retries_left > 0 {
                    retries_left -= 1;
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
                return Err(format!("返回 {code}: {}", detail.trim()));
            }
            Err(ureq::Error::Transport(transport)) => {
                if retries_left > 0 {
                    retries_left -= 1;
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
                return Err(format!("连接失败: {transport}"));
            }
        }
    };
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("回复解析失败: {e}"))?;
    // A relay may answer 200 with an error object instead of choices.
    if let Some(error) = value.get("error") {
        let detail = error["message"]
            .as_str()
            .or_else(|| error.as_str())
            .unwrap_or("");
        return Err(format!("接口报错：{}", detail.trim()));
    }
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
    attachments: Vec<Attachment>,
    context: Option<String>,
    sender: Sender<Reply>,
) {
    let worker = sender.clone();
    let spawned = std::thread::Builder::new()
        .name("DeepSeek".into())
        .spawn(move || {
            let reply = match request(
                &config,
                &messages,
                384_000,
                &attachments,
                context.as_deref(),
            ) {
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

/// The last /ai exchanges as prompt text for /build (empty when there are none).
pub(super) fn chat_history_text() -> String {
    let chat = chat().lock().unwrap();
    if chat.history.is_empty() {
        return String::new();
    }
    let mut text = String::from("最近的对话（/ai，供参考）：\n");
    for (role, content) in chat.history.iter().rev().take(6).rev() {
        let who = if role == "assistant" { "AI" } else { "用户" };
        text.push_str(&format!("{who}：{content}\n"));
    }
    text
}

/// An error joins the conversation, so the next request can see what went wrong.
pub(super) fn note_error(text: &str) {
    let mut chat = chat().lock().unwrap();
    chat.history
        .push(("user".to_string(), format!("（上一次请求失败）{text}")));
    let overflow = chat.history.len().saturating_sub(HISTORY_LIMIT);
    if overflow > 0 {
        chat.history.drain(..overflow);
    }
}

/// A world is left or joined: forget the conversations and builds of the last one.
pub(in crate::game) fn forget_world() {
    if let Ok(mut chat) = chat().lock() {
        chat.history.clear();
    }
    super::deepseek_build::forget_builds();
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
            self.chat_ticks(),
            focused,
        );
    }

    /// The tick a chat line is stamped with: `visual_ticks`'s rule, without the turn argument.
    fn chat_ticks(&self) -> u64 {
        if self.common.clock.still() {
            self.common.level_data.game_time.max(0) as u64
        } else {
            self.common.ticks
        }
    }

    /// A reply's line: the name in aqua, then the text.
    pub(super) fn deepseek_line(prefix: &str, text: &str, color: u32) -> Text {
        Text::literal(prefix)
            .with_color(AQUA)
            .append(Text::untrusted(text).with_color(color))
    }

    /// The chat box's line: `!ai`/`/ai` are ours; anything else is the game's. Returns whether it
    /// was ours, so the caller leaves the message unsent.
    pub(super) fn deepseek_chat_line(&mut self, lp: &mut crate::game::ClientTurn, message: &str) -> bool {
        // `/help` alone lists our commands (the vanilla /help keeps its arguments and others).
        if message == "/help" || message == "!help" {
            self.deepseek_help();
            return true;
        }
        // `/provider [名字]`: the AI interface requests go to (deepseek, openai, a relay).
        if let Some(rest) = message
            .strip_prefix("/provider")
            .or_else(|| message.strip_prefix("!provider"))
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.deepseek_provider(rest.trim());
            return true;
        }
        // `/baseurl [地址]`: the current interface's base URL (a relay's, say).
        if let Some(rest) = message
            .strip_prefix("/baseurl")
            .or_else(|| message.strip_prefix("!baseurl"))
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.deepseek_base_url(rest.trim());
            return true;
        }
        // `/autoscan [on|off|半径 下 上]`: whether /build carries the surroundings scan.
        if let Some(rest) = message
            .strip_prefix("/autoscan")
            .or_else(|| message.strip_prefix("!autoscan"))
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.deepseek_autoscan(rest.trim());
            return true;
        }
        // `/scan`: shows the surroundings scan in the chat.
        if let Some(rest) = message
            .strip_prefix("/scan")
            .or_else(|| message.strip_prefix("!scan"))
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            self.deepseek_scan(lp, rest.trim());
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
            self.deepseek_pixelart_model(lp, rest.trim());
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
            self.deepseek_pixelart(lp, rest.trim());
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
            let config = read_config();
            let text = if !config.api_key.trim().is_empty() {
                "密钥已设置。发送 !ai <问题> 提问。"
            } else {
                "还没有密钥：/ai key <密钥>"
            };
            self.deepseek_say(Self::deepseek_line("[AI] ", text, YELLOW));
            return true;
        }
        self.deepseek_ask(rest);
        true
    }

    /// `/help`: every command of ours, one chat line each. Any new command must get a line
    /// here in the same change.
    fn deepseek_help(&mut self) {
        const LINES: [&str; 17] = [
            "/ai <问题> — 问 AI（回答进聊天）；/ai key <密钥> 设置当前接口的密钥",
            "/provider [名字] — 查看或切换 AI 接口：deepseek / openai / 自定义中转站",
            "/baseurl [地址] — 查看或设置当前接口地址（如 https://api.openai.com/v1）",
            "/model [名字] — 查看或设置当前接口的模型",
            "/think [true|false] — 仅 DeepSeek 接口的思考模式开关",
            "/file — 选文件（图片/文本，可多选、可多次追加），附给下一次 /ai 或 /build；/file clear 清除",
            "/build <描述> — 让模型规划并建造（需要作弊/OP）",
            "/tick [1~10] — 查询或设置施工时两条命令间的 tick 数",
            "/batch [1~128] — 每 tick 发几条建造命令（默认 1，/bitch 也行）",
            "/pixelart [宽] [高] — 把图片砌成 16 色混凝土像素墙（别名 /px；宽 1~128，高 1~256，不写高按比例）",
            "/pixelartmodel [宽] [高] — 让模型逐格挑任意方块（别名 /pxm；宽 1~64，高 1~256）",
            "/scan [半径 下 上] — 查看周围方块扫描（高度图 + 方块种类；半径 1~128，下 0~32，上 0~64）",
            "/autoscan [on|off|半径 下 上] — /build 是否附带周围扫描（默认关；改参数不自动打开；半径 1~128，下 0~32，上 0~64）",
            "/build 会记住最近 3 次施工，也参考最近的 /ai 对话；换世界时清空",
            "/ai 保留最近 20 条对话（10 轮），重启后清空",
            "/help — 这个列表",
            "配置在 deepseek.txt：provider=<名字> · <名字>.base_url / .api_key / .model · deepseek 沿用旧字段名 · tick / batch / scan",
        ];
        for line in LINES {
            self.deepseek_say(Self::deepseek_line("[帮助] ", line, YELLOW));
        }
    }

    /// The usage line, with where the settings are read from.
    fn deepseek_usage(&mut self) {
        let config = read_config();
        let text = format!(
            "{} · !ai <问题> · /ai key <密钥> · /provider · /baseurl · /model <模型> · /think · /file · /tick · /batch · 配置: {}",
            config.provider,
            settings_path().display()
        );
        self.deepseek_say(Self::deepseek_line("[AI] ", &text, YELLOW));
    }

    /// `/autoscan [on|off] [半径] [下] [上]`: whether /build carries the surroundings scan, and
    /// how far it looks.
    fn deepseek_autoscan(&mut self, arg: &str) {
        let config = read_config();
        if arg.is_empty() {
            let text = format!(
                "自动扫描：{}（半径 {} 格，下 {} 格，上 {} 格）· /autoscan on|off · /autoscan 8 2 24",
                if config.scan { "开" } else { "关" },
                config.scan_radius,
                config.scan_down,
                config.scan_up
            );
            self.deepseek_say(Self::deepseek_line("[AI] ", &text, YELLOW));
            return;
        }
        let mut on = None;
        let mut numbers: Vec<i32> = Vec::new();
        for token in arg.split_whitespace() {
            match token {
                "on" | "true" | "开" => on = Some(true),
                "off" | "false" | "关" => on = Some(false),
                _ => match token.parse::<i32>() {
                    Ok(number) => numbers.push(number),
                    Err(_) => {
                        let text = "用法：/autoscan on|off 或 /autoscan 半径 下 上";
                        self.deepseek_say(Self::deepseek_line("[AI] ", text, YELLOW));
                        return;
                    }
                },
            }
        }
        if numbers.len() > 3 {
            let text = "用法：/autoscan on|off 或 /autoscan 半径 下 上";
            self.deepseek_say(Self::deepseek_line("[AI] ", text, YELLOW));
            return;
        }
        let mut radius = config.scan_radius;
        let mut down = config.scan_down;
        let mut up = config.scan_up;
        if !numbers.is_empty() {
            radius = numbers[0].clamp(1, 128);
            if let Some(value) = numbers.get(1) {
                down = (*value).clamp(0, 32);
            }
            if let Some(value) = numbers.get(2) {
                up = (*value).clamp(0, 64);
            }
        }
        let mut error = None;
        if let Some(on) = on {
            if let Err(e) = write_scan(on) {
                error = Some(e.to_string());
            }
        }
        if !numbers.is_empty() {
            if let Err(e) = write_scan_range(radius, down, up) {
                error = Some(e.to_string());
            }
        }
        let text = match error {
            Some(e) => format!("保存失败: {e}"),
            None => {
                let config = read_config();
                format!(
                    "自动扫描：{}（半径 {} 格，下 {} 格，上 {} 格）",
                    if config.scan { "开" } else { "关" },
                    config.scan_radius,
                    config.scan_down,
                    config.scan_up
                )
            }
        };
        let color = if text.starts_with("保存失败") { RED } else { GRAY };
        self.deepseek_say(Self::deepseek_line("[AI] ", &text, color));
    }

    /// `/scan [半径 下 上]`: shows the surroundings scan in the chat, as /build would carry it.
    fn deepseek_scan(&mut self, lp: &mut crate::game::ClientTurn, arg: &str) {
        let config = read_config();
        let mut numbers = arg
            .split_whitespace()
            .filter_map(|token| token.parse::<i32>().ok());
        let radius = numbers.next().unwrap_or(config.scan_radius).clamp(1, 128);
        let down = numbers.next().unwrap_or(config.scan_down).clamp(0, 32);
        let up = numbers.next().unwrap_or(config.scan_up).clamp(0, 64);
        let scan = self.surroundings(lp, radius, down, up);
        if scan.is_empty() {
            let text = "还没进入世界";
            self.deepseek_say(Self::deepseek_line("[扫描] ", text, YELLOW));
            return;
        }
        for line in scan.lines() {
            self.deepseek_say(Self::deepseek_line("[扫描] ", line, GRAY));
        }
    }

    /// `/provider [名字]`: lists the AI interfaces and switches the one requests go to.
    fn deepseek_provider(&mut self, arg: &str) {
        let config = read_config();
        let mut arg = arg.trim();
        if let Some(rest) = arg.strip_prefix("use ") {
            arg = rest.trim();
        }
        if arg.is_empty() || arg == "list" {
            let list = provider_names()
                .iter()
                .map(|name| {
                    if *name == config.provider {
                        format!("[{name}]")
                    } else {
                        name.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
            let text = format!(
                "当前：{} · 模型 {} · {} · 接口 {} · 可从这些里选：{} · /provider <名字> 切换",
                config.provider,
                config.model,
                if config.api_key.trim().is_empty() {
                    "未设密钥"
                } else {
                    "密钥已设"
                },
                config.base_url,
                list
            );
            self.deepseek_say(Self::deepseek_line("[AI] ", &text, YELLOW));
            return;
        }
        let name = arg.to_ascii_lowercase();
        if name.len() > 24
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            let text = "名字只能用字母、数字、- 或 _";
            self.deepseek_say(Self::deepseek_line("[AI] ", text, RED));
            return;
        }
        let text = match write_provider(&name) {
            Ok(()) => format!("已切换到 {name}（用 /ai key、/model、/baseurl 配置它）"),
            Err(e) => format!("保存失败: {e}"),
        };
        let color = if text.starts_with("已切换") { GRAY } else { RED };
        self.deepseek_say(Self::deepseek_line("[AI] ", &text, color));
    }

    /// `/baseurl [地址]`: shows or sets the current interface's base URL (a relay's, say).
    fn deepseek_base_url(&mut self, arg: &str) {
        let config = read_config();
        if arg.is_empty() {
            let text = format!(
                "当前接口：{}（{}）· 用法：/baseurl https://api.openai.com/v1",
                config.base_url, config.provider
            );
            self.deepseek_say(Self::deepseek_line("[AI] ", &text, YELLOW));
            return;
        }
        if !(arg.starts_with("http://") || arg.starts_with("https://")) {
            let text = "地址要以 http:// 或 https:// 开头";
            self.deepseek_say(Self::deepseek_line("[AI] ", text, YELLOW));
            return;
        }
        let text = match write_base_url(arg) {
            Ok(()) => format!("接口地址已设为 {arg}"),
            Err(e) => format!("保存失败: {e}"),
        };
        let color = if text.starts_with("接口地址已设") { GRAY } else { RED };
        self.deepseek_say(Self::deepseek_line("[AI] ", &text, color));
    }

    /// `/model <name>`: the model every request reads from `deepseek.txt`.
    fn deepseek_model(&mut self, name: &str) {
        if name.is_empty() {
            let config = read_config();
            let text = format!(
                "当前模型：{}（{}）· 用法：/model gpt-4o-mini",
                config.model, config.provider
            );
            self.deepseek_say(Self::deepseek_line("[AI] ", &text, YELLOW));
            return;
        }
        if name.len() > 64
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':'))
        {
            let text = "模型名只能用字母、数字和 - _ . / :";
            self.deepseek_say(Self::deepseek_line("[AI] ", text, RED));
            return;
        }
        let text = match write_model(name) {
            Ok(()) => format!("模型已设为 {name}"),
            Err(e) => format!("保存失败: {e}"),
        };
        let color = if text.starts_with("模型已设") { GRAY } else { RED };
        self.deepseek_say(Self::deepseek_line("[AI] ", &text, color));
    }

    /// `/think [true|false]`: shows or sets the model's thinking mode (deepseek-flash turns it on
    /// by default; `/think false` sends `{"thinking":{"type":"disabled"}}`).
    fn deepseek_think(&mut self, arg: &str) {
        let config = read_config();
        if !(config.provider == "deepseek"
            || config.base_url.to_ascii_lowercase().contains("deepseek"))
        {
            let text = "思考模式开关只对 DeepSeek 接口有效（当前接口不发这个参数）";
            self.deepseek_say(Self::deepseek_line("[AI] ", text, YELLOW));
            return;
        }
        if arg.is_empty() {
            let state = match config.thinking {
                Some(true) => "思考模式：开",
                Some(false) => "思考模式：关",
                None => "思考模式：未设置（API 默认开）",
            };
            let text = format!("{state} · 用法：/think true|false");
            self.deepseek_say(Self::deepseek_line("[AI] ", &text, YELLOW));
            return;
        }
        let on = match arg {
            "true" | "on" | "enabled" | "1" => true,
            "false" | "off" | "disabled" | "0" => false,
            _ => {
                let text = "用法：/think true|false";
                self.deepseek_say(Self::deepseek_line("[AI] ", text, YELLOW));
                return;
            }
        };
        let text = match write_thinking(on) {
            Ok(()) => format!("思考模式已{}", if on { "开启" } else { "关闭" }),
            Err(e) => format!("保存失败: {e}"),
        };
        let color = if text.starts_with("思考模式已") { GRAY } else { RED };
        self.deepseek_say(Self::deepseek_line("[AI] ", &text, color));
    }

    /// `/pixelartmodel [宽] [高]` (or `/pxm`): the model picks any block per cell of the image's
    /// grid (not just the 16 concrete colours), and the client cuts the grid and places the wall.
    fn deepseek_pixelart_model(&mut self, lp: &mut crate::game::ClientTurn, arg: &str) {
        if super::deepseek_build::busy() || pxm().lock().unwrap().is_some() {
            let text = "还在施工或等模型，稍等";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, YELLOW));
            return;
        }
        let Some(attachment) = take_attachments().into_iter().rev().find(|a| a.image) else {
            let text = "先用 /file 选一张图片，再 /pxm 32";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, YELLOW));
            return;
        };
        let mut numbers = arg.split_whitespace().filter_map(|s| s.parse::<u32>().ok());
        let width = numbers.next().unwrap_or(32).clamp(1, 64);
        let height_wanted = numbers.next().map(|h| h.clamp(1, 256));
        let Some(player) = lp.common.pl.player.as_ref() else {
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
            let msg = "还没有密钥：先 /ai key <你的 API Key>";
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
                    let reply = match request(
                        &config,
                        &messages,
                        384_000,
                        std::slice::from_ref(&attachment),
                        None,
                    ) {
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
    fn deepseek_pxm_tick(&mut self, lp: &mut crate::game::ClientTurn) {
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
                    self.silence_feedback(lp);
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
                note_error(&problem);
                let text = format!("没能生成像素画：{}", problem.trim());
                self.deepseek_say(Self::deepseek_line("[像素画] ", &text, RED));
            }
        }
    }

    /// `/pixelart [宽] [高]` (or `/px`): the attached image becomes a wall of concrete blocks in
    /// front of the player. The client does the grid, the palette match and the coordinates.
    fn deepseek_pixelart(&mut self, lp: &mut crate::game::ClientTurn, arg: &str) {
        if super::deepseek_build::busy() {
            let text = "还在施工，等这一轮做完";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, YELLOW));
            return;
        }
        let Some(attachment) = take_attachments().into_iter().rev().find(|a| a.image) else {
            let text = "先用 /file 选一张图片，再 /pixelart 32";
            self.deepseek_say(Self::deepseek_line("[像素画] ", text, YELLOW));
            return;
        };
        let mut numbers = arg.split_whitespace().filter_map(|s| s.parse::<u32>().ok());
        let width = numbers.next().unwrap_or(32).clamp(1, 128);
        let height_wanted = numbers.next().map(|h| h.clamp(1, 256));
        let Some(player) = lp.common.pl.player.as_ref() else {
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
        self.silence_feedback(lp);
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
            self.deepseek_say(Self::deepseek_line("[AI] ", &text, YELLOW));
            return;
        }
        let value = arg.parse::<u64>().unwrap_or(2).clamp(1, 10);
        let text = match set_tick_gap(value) {
            Ok(()) => format!("发送间隔已设为 {value} tick"),
            Err(e) => format!("保存失败: {e}"),
        };
        let color = if text.starts_with("发送间隔已设") { GRAY } else { RED };
        self.deepseek_say(Self::deepseek_line("[AI] ", &text, color));
    }

    /// `/batch [1..=128]`: shows or sets how many build commands are sent each tick.
    fn deepseek_batch(&mut self, arg: &str) {
        if arg.is_empty() {
            let n = batch_size();
            let text = format!("每 tick 发 {n} 条命令 · 用法：/batch 1~128");
            self.deepseek_say(Self::deepseek_line("[AI] ", &text, YELLOW));
            return;
        }
        let value = arg.parse::<u64>().unwrap_or(1).clamp(1, 128);
        let text = match set_batch_size(value) {
            Ok(()) => format!("每 tick 发 {value} 条命令"),
            Err(e) => format!("保存失败: {e}"),
        };
        let color = if text.starts_with("每 tick 发") { GRAY } else { RED };
        self.deepseek_say(Self::deepseek_line("[AI] ", &text, color));
    }

    /// `/file`: the system's picker for the next request; `/file clear` drops what is attached.
    fn deepseek_file(&mut self, arg: &str) {
        if arg == "clear" {
            let had = take_attachments().len();
            let text = if had > 0 {
                format!("已清除 {had} 个附件")
            } else {
                "没有附件".to_string()
            };
            self.deepseek_say(Self::deepseek_line("[AI] ", &text, YELLOW));
            return;
        }
        if !arg.is_empty() {
            let text = "用法：/file（选文件），/file clear（清除）";
            self.deepseek_say(Self::deepseek_line("[AI] ", text, YELLOW));
            return;
        }
        if sunrise_client::platform::pick_file_for_deepseek() {
            let text = "请在文件管理器里选文件（图片或文本，可多选）";
            self.deepseek_say(Self::deepseek_line("[AI] ", text, GRAY));
        } else {
            let text = "这台设备打不开文件选择器";
            self.deepseek_say(Self::deepseek_line("[AI] ", text, RED));
        }
    }

    /// `/ai key <key>`: writes the key beside `options.txt`.
    fn deepseek_set_key(&mut self, key: &str) {
        let provider = read_config().provider;
        let text = if key.is_empty() {
            "/ai key <密钥>".to_string()
        } else if key.len() < 16 {
            "这不像一个 API Key（太短了）".to_string()
        } else {
            match write_api_key(key) {
                Ok(()) => format!(
                    "{} 的密钥已保存到 {}",
                    provider,
                    settings_path().display()
                ),
                Err(e) => format!("保存失败: {e}"),
            }
        };
        let color = if text.contains("密钥已保存") {
            GRAY
        } else {
            RED
        };
        self.deepseek_say(Self::deepseek_line("[AI] ", &text, color));
    }

    /// One question, sent to the worker thread.
    fn deepseek_ask(&mut self, prompt: &str) {
        let config = read_config();
        if config.api_key.trim().is_empty() {
            let text = format!(
                "{} 还没有配置密钥。发送 /ai key <密钥> 设置一次即可。",
                config.provider
            );
            self.deepseek_say(Self::deepseek_line("[AI] ", &text, YELLOW));
            return;
        }
        self.deepseek_say(Self::deepseek_line(
            "[AI] 问: ",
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
                "[AI] ",
                "上一个问题还在回答，稍等一下。",
                YELLOW,
            ));
            return;
        }
        let attachments = take_attachments();
        let context = super::deepseek_build::past_summary();
        let context = if context.is_empty() {
            None
        } else {
            Some(context)
        };
        spawn_request(config, messages, attachments, context, sender);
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
                self.deepseek_say(Self::deepseek_line("[AI] ", &text, RED));
                continue;
            }
            let image = mime_of(&name).is_some();
            if !image && std::str::from_utf8(&data).is_err() {
                let text = format!("{name} 不是图片也不是文本，发不了");
                self.deepseek_say(Self::deepseek_line("[AI] ", &text, RED));
                continue;
            }
            let kb = data.len().div_ceil(1024);
            let count = {
                let mut chat = chat().lock().unwrap();
                chat.attachment.push(Attachment {
                    name: name.clone(),
                    image,
                    data,
                });
                chat.attachment.len()
            };
            let text = format!(
                "已附加：{name}（{kb} KB），现在共 {count} 个——接着发送 /ai 或 /build"
            );
            self.deepseek_say(Self::deepseek_line("[AI] ", &text, YELLOW));
        }
    }

    /// Collects a finished answer on the game thread and shows it. Called from `Game::tick` for a
    /// game under a server (`remote` set), which the window always is.
    pub(super) fn deepseek_tick(&mut self, lp: &mut crate::game::ClientTurn) {
        self.deepseek_attachments();
        self.deepseek_pxm_tick(lp);
        let mut finished: Vec<Reply> = Vec::new();
        {
            let mut chat = chat().lock().unwrap();
            while let Ok(reply) = chat.receiver.try_recv() {
                chat.pending = false;
                if let Some(answer) = &reply.answer {
                    chat.history.push(("assistant".to_string(), answer.clone()));
                } else {
                    chat.history.push((
                        "user".to_string(),
                        format!("（上一次请求失败）{}", reply.text),
                    ));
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
                Self::deepseek_line("[AI] ", &clip(&text, ANSWER_LIMIT), WHITE)
            } else {
                Self::deepseek_line("[AI] ", &text, RED)
            };
            self.deepseek_say(line);
        }
    }
}
