//! Headless multiplayer client for `tools/test_dedicated_server_parity.py`:
//! with `--server` and `SUNRISE_NET_REPORT` set, the client joins without a
//! window, waits until it stands in the world with the chunks around it,
//! sends a chat message and `/list` (or the lines of `SUNRISE_NET_CHAT`,
//! split by `;`, one at a time; `.delay N` sets Chat Delay instead, `.click COMMAND` runs a clicked command and
//! `.answer yes` or `.answer no` answers what it asks), collects the chat it is shown, leaves and
//! writes a JSON report (position, chunks, chat lines, whether it signed its
//! chat, whether the server kept it connected throughout). With `SUNRISE_NET_QUIET` (lines
//! split by `;`) it then sends them as one batch of a mod's quiet commands
//! (`sunrise_protocol::quiet`, `tools/quiet_commands_e2e.py`) and waits two
//! seconds for any chat they bring. `SUNRISE_NET_ENTITY_TAG` also records one
//! entity type tag at join and waits for its membership to change in play.
//! `SUNRISE_NET_PACKETS` names a JSONL capture of inbound play packets.
use crate::game::ClientGame;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use sunrise_client::net::{PacketRecorder, RecorderStatus};
use sunrise_game_data::Result;
use sunrise_protocol::packets::play::Clientbound;

struct PacketLog {
    path: PathBuf,
    start: Instant,
    rows: Mutex<Vec<String>>,
}

impl PacketRecorder for PacketLog {
    fn is_active(&self) -> bool {
        true
    }

    fn received(&self, _: &Clientbound, id: i32, payload: &[u8]) {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut prefix = Vec::with_capacity(5);
        sunrise_core::vanilla_bytes::write_varint(&mut prefix, id);
        let mut hex = String::with_capacity(2 * (prefix.len() + payload.len()));
        for &byte in prefix.iter().chain(payload) {
            hex.push(DIGITS[usize::from(byte >> 4)] as char);
            hex.push(DIGITS[usize::from(byte & 0xf)] as char);
        }
        let mut rows = self.rows.lock().unwrap();
        let row = json!({
            "sequence": rows.len(),
            "timestamp_ms": self.start.elapsed().as_millis() as u64,
            "payload": hex,
        });
        rows.push(row.to_string());
    }

    // The parity oracle compares incoming server packets, not client-generated poses.
    fn record_packet(&self, _: i32, _: &[u8]) {}

    fn status(&self) -> RecorderStatus {
        let rows = self.rows.lock().unwrap();
        RecorderStatus {
            active: true,
            path: self.path.clone(),
            elapsed: self.start.elapsed(),
            packet_count: rows.len() as u64,
            bytes_written: 0,
            error: None,
        }
    }

    fn stop(self: Box<Self>) -> std::io::Result<PathBuf> {
        use std::io::Write as _;

        let mut output = std::io::BufWriter::new(std::fs::File::create(&self.path)?);
        for row in self.rows.into_inner().unwrap() {
            writeln!(output, "{row}")?;
        }
        output.flush()?;
        Ok(self.path)
    }
}

impl ClientGame<'_> {
    pub(in crate::game::client_side) fn run_net_harness(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        report: &Path,
    ) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut next = Instant::now();
        let mut spawned_at: Option<Instant> = None;
        let mut last_chunks = 0;
        let mut quiet_since = Instant::now();
        let mut step = 0;
        let mut step_at = Instant::now();
        let mut chat_at = 0;
        let mut position = None;
        let quiet: Vec<String> = std::env::var("SUNRISE_NET_QUIET")
            .map(|v| v.split(';').map(str::to_owned).collect())
            .unwrap_or_default();
        let lines: Vec<String> = std::env::var("SUNRISE_NET_CHAT")
            .map(|v| v.split(';').map(str::to_owned).collect())
            .unwrap_or_else(|_| vec!["hello from the sunrise client".into(), "/list".into()]);
        let mut sent = 0;
        let mut prompts = Vec::new();
        let mut chat_box = None;
        let mut signed = false;
        let mut chunks = 0;
        let mut error = None;
        let entity_tag = std::env::var("SUNRISE_NET_ENTITY_TAG").ok();
        let packets = std::env::var_os("SUNRISE_NET_PACKETS").map(PathBuf::from);
        let mut entity_tag_snapshots = Vec::new();
        while Instant::now() < deadline {
            self.side_update_world(lp);
            if self.client.remote.is_none() {
                error = Some(match self.client.title.0.as_ref().map(|t| &t.mode) {
                    Some(sunrise_client::title::Mode::Multiplayer(
                        sunrise_client::multiplayer::Screen::Disconnected { reason, .. },
                    )) => format!("disconnected: {}", reason.plain()),
                    _ => "disconnected".to_owned(),
                });
                break;
            }
            if Instant::now() >= next {
                next += Duration::from_millis(50);
                self.tick(lp)?;
                // Gui.tick: ChatListener.tick, which the frame runs in play.
                self.tick_chat_queue(lp);
            }
            let now = Instant::now();
            if let Some(p) = lp.common.pl.player.as_ref() {
                spawned_at.get_or_insert(now);
                position.get_or_insert([p.position.x, p.position.y, p.position.z]);
            }
            let count = lp.common.lv.world.chunks.len();
            if count != last_chunks {
                last_chunks = count;
                quiet_since = now;
            }
            // Each step waits for what it sent to be answered (its chat line,
            // the /list reply), however busy the machine, up to 15 s.
            let shown = self.client.remote.as_ref().map_or(0, |r| r.chat.len());
            let answered = shown > chat_at
                || self.client.command_prompt.0.is_some()
                || now - step_at > Duration::from_secs(15);
            if let Some(tag) = &entity_tag
                && (step != 0 || spawned_at.is_some() && count > 0)
            {
                let members = self.items().entity_type_tags.ordered().get(tag);
                if entity_tag_snapshots.last().map(Option::as_ref) != Some(members) {
                    entity_tag_snapshots.push(members.cloned());
                }
            }
            match step {
                0 if spawned_at.is_some()
                    && count > 0
                    && now - quiet_since > Duration::from_secs(3) =>
                {
                    chunks = count;
                    signed = self
                        .client
                        .remote
                        .as_ref()
                        .is_some_and(|r| r.secure_chat.signed());
                    if let (Some(path), Some(remote)) = (&packets, &self.client.remote) {
                        remote.session.start_recording(
                            PacketLog {
                                path: path.clone(),
                                start: now,
                                rows: Mutex::default(),
                            },
                            |_| {},
                        );
                    }
                    self.send_signed_chat_input(lp, &lines[0]);
                    sent = 1;
                    step = 2;
                    step_at = now;
                    chat_at = shown;
                }
                2 if answered && sent < lines.len() => {
                    let line = &lines[sent];
                    if let Some(delay) = line.strip_prefix(".delay ") {
                        self.client.settings.chat_delay = delay.parse().unwrap_or(0.0);
                    } else if let Some(command) = line.strip_prefix(".click ") {
                        self.click_command(lp, command);
                        prompts.push(self.command_prompt_message());
                    } else if let Some(answer) = line.strip_prefix(".answer ") {
                        self.answer_command_prompt(lp, answer == "yes");
                        chat_box = self
                            .client
                            .chat_ui
                            .chat_screen
                            .as_ref()
                            .map(|c| c.value().to_owned());
                    } else {
                        self.send_signed_chat_input(lp, line);
                    }
                    sent += 1;
                    step_at = now;
                    chat_at = shown;
                }
                2 if answered && !quiet.is_empty() => {
                    for data in sunrise_protocol::quiet::encode("net_harness", &quiet) {
                        self.send(
                            lp,
                            sunrise_protocol::packets::play::Serverbound::CustomPayload(
                                sunrise_protocol::packets::configuration::CustomPayload {
                                    channel: sunrise_protocol::quiet::CHANNEL.into(),
                                    data,
                                },
                            ),
                        );
                    }
                    step = 4;
                    step_at = now;
                }
                4 if now - step_at > Duration::from_secs(2) => {
                    step = 3;
                    break;
                }
                2 if answered && (entity_tag.is_none() || entity_tag_snapshots.len() >= 2) => {
                    step = 3;
                    break;
                }
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if step < 3 && error.is_none() {
            error = Some(format!("timed out at step {step}"));
        }
        let chat: Vec<String> = self
            .client
            .remote
            .as_ref()
            .map(|r| r.chat.iter().map(|(t, _)| t.clone()).collect())
            .unwrap_or_default();
        if packets.is_some()
            && let Some(Err(e)) = self
                .client
                .remote
                .as_ref()
                .and_then(|r| r.session.stop_recording())
        {
            error.get_or_insert(format!("SUNRISE_NET_PACKETS: {e}"));
        }
        if self.client.remote.is_some() {
            self.leave_server(lp, None)?;
        }
        std::fs::write(
            report,
            json!({
                "position": position,
                "chunks": chunks,
                "chat": chat,
                "signed": signed,
                "prompts": prompts,
                "chat_box": chat_box,
                "entity_tag_snapshots": entity_tag_snapshots,
                "error": error,
            })
            .to_string(),
        )?;
        Ok(())
    }
}

use sunrise_gameplay_common::game::side_ops::events::EventsSideGameExt as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;
