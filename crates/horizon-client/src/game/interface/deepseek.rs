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

use super::{Game, Screen};
use horizon_client::chat::ChatSource;
use horizon_client::text::{AQUA, GRAY, RED, WHITE, YELLOW};
use horizon_client::text::Text;
use std::{
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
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
}

/// `deepseek.txt` in the game folder.
fn settings_path() -> PathBuf {
    horizon_client::logging::player_dir().join("deepseek.txt")
}

/// The settings from the file, with the environment's key under it.
pub(super) fn read_config() -> Config {
    let mut config = Config {
        api_key: std::env::var("DEEPSEEK_API_KEY").unwrap_or_default(),
        model: "deepseek-flash".to_string(),
        base_url: "https://api.deepseek.com".to_string(),
        thinking: None,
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
        .timeout_read(Duration::from_secs(270))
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

impl Game<'_> {
    /// A chat line for the chat history, `Client` so it reads as the client's own.
    pub(super) fn deepseek_say(&mut self, text: Text) {
        let focused = self.screen == Screen::Chat;
        self.ui.chat.add(
            &self.gui.atlas,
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

    /// The usage line, with where the settings are read from.
    fn deepseek_usage(&mut self) {
        let text = format!(
            "!ai <问题> 提问 · /ai key <密钥> 设置 · 配置: {}",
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
        if horizon_client::platform::pick_file_for_deepseek() {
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
        let dir = horizon_client::logging::private_home().join("deepseek-attach");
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
