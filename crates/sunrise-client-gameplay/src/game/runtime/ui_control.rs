//! The widget tree of the open screen for agents (`ui`, `click ID`, `set ID
//! VALUE`; docs/agent-control.md): what the last frame drew, with ids, and
//! clicks that go through the same window events as the mouse.
use super::event_loop::EventLoopCtl;
use super::{Screen, agent::Handled};
use serde_json::{Value, json};
use std::{
    sync::mpsc::Sender,
    time::{Duration, Instant},
};
use sunrise_client::{
    creative::Creative,
    widgets::{self, Kind, Node},
};
use sunrise_game_data::Result;
use sunrise_sim::control::Request;
use winit::event::MouseButton;

pub(in crate::game) const HELP: &[&str] = &[
    "ui                             every widget of the open screen: id, kind, label, bounds, value",
    "click ID [right|middle] [shift] click a widget of ui by its id (slot-N: as click-slot N)",
    "set ID VALUE                   move a slider to VALUE (0..1), as a click on its track",
];

/// After a click, `ui`, `click` and `set` wait for a frame drawn since, so
/// they never read the screen the click left; before the first frame, for
/// that one, as a game answers its socket before it has drawn anything.
#[derive(Default)]
pub(in crate::game) struct UiWait {
    /// The widget generation at the last click, and when it happened.
    after: Option<(u64, Instant)>,
    waiting: Vec<Request>,
}

impl UiWait {
    fn stale(&self) -> bool {
        widgets::generation() == 0
            || self.after.is_some_and(|(generation, at)| {
                generation == widgets::generation() && at.elapsed() < Duration::from_secs(1)
            })
    }
    /// The commands that can run now.
    pub(in crate::game::client_side) fn ready(&mut self) -> Vec<Request> {
        if self.stale() {
            return Vec::new();
        }
        self.after = None;
        std::mem::take(&mut self.waiting)
    }
    /// The screen changed: widget commands wait for it to be drawn again.
    pub(in crate::game::client_side) fn clicked(&mut self) {
        self.after = Some((widgets::generation(), Instant::now()));
    }
}

impl crate::game::ClientGame<'_> {
    /// The open screen's widgets: those the last frame drew, then the slots
    /// of an open inventory or menu (`slot-ID`, the ids of `click-slot`).
    pub(in crate::game::client_side) fn ui_nodes(&self, lp: &crate::game::ClientTurn) -> Vec<Node> {
        let size = self
            .renderer_gui_frame()
            .map(|frame| frame.gui.size.map(|axis| axis as f32));
        let mut nodes = widgets::tree(&widgets::last_labelled(), &widgets::last_targets(), size);
        if matches!(self.client.screen, Screen::Inventory | Screen::Creative)
            && self.client.title.0.is_none()
            && self.client.book.is_none()
            && let Ok((ox, oy)) = self.gui_origin(lp)
        {
            nodes.extend(self.slots(lp).into_iter().map(|i| {
                let (x, y) = self.slot_position(lp, i);
                Node {
                    id: format!("slot-{i}"),
                    kind: Kind::Slot,
                    label: None,
                    rect: [ox + x, oy + y, 16.0, 16.0],
                    enabled: true,
                }
            }));
        }
        nodes
    }

    fn node_value(&mut self, lp: &mut crate::game::ClientTurn, node: &Node) -> Value {
        let mut v = json!({
            "id": node.id,
            "kind": node.kind.name(),
            "bounds": node.rect,
            "enabled": node.enabled,
        });
        if let Some(label) = &node.label {
            v["label"] = json!(label);
        }
        match node.kind {
            Kind::Slider { value, .. } => v["value"] = json!(value),
            Kind::Tab(selected) => v["selected"] = json!(selected),
            Kind::Slot => {
                if let Some(slot) = node.id.strip_prefix("slot-").and_then(|s| s.parse().ok()) {
                    let stack = if slot == 200 {
                        self.craft_result(lp)
                    } else if slot >= Creative::DISPLAY {
                        // An item tab's display slot shows the tab's list.
                        self.creative_display_stack(slot)
                    } else {
                        self.slot_mut(lp, slot).clone()
                    };
                    v["stack"] = stack.map_or(Value::Null, |s| self.stack_value(&s));
                }
            }
            _ => {}
        }
        v
    }

    fn find_node(&self, lp: &crate::game::ClientTurn, id: &str) -> Result<Node> {
        let nodes = self.ui_nodes(lp);
        nodes.iter().find(|n| n.id == id).cloned().ok_or_else(|| {
            let ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
            format!(
                "no widget {id:?} on the {} screen; widgets: {ids:?}",
                self.screen_label(lp)
            )
            .into()
        })
    }

    /// `ui`, `click` and `set`, and `screen` and `click-button` held until the first frame;
    /// `Handled::No` for other commands.
    pub(in crate::game::client_side) fn ui_command(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        words: &[&str],
        line: &str,
        reply: &Sender<String>,
        event_loop: &dyn EventLoopCtl,
    ) -> Result<Handled> {
        // `screen` and `click-button` read the last drawn frame too: they wait for the first.
        let first_frame =
            matches!(words[0], "screen" | "click-button") && widgets::generation() == 0;
        if !matches!(words[0], "ui" | "click" | "set") && !first_frame {
            return Ok(Handled::No);
        }
        if self.client.ui_wait.0.stale() {
            self.client.ui_wait.0.waiting.push(Request {
                line: line.to_owned(),
                reply: reply.clone(),
            });
            return Ok(Handled::Deferred);
        }
        let id = || words.get(1).copied().ok_or("missing the widget id; see ui");
        match words[0] {
            "ui" => {
                let nodes = self.ui_nodes(lp);
                let widgets: Vec<Value> = nodes.iter().map(|n| self.node_value(lp, n)).collect();
                let size = self
                    .renderer_gui_frame()
                    .map(|frame| frame.gui.size.map(|axis| (axis as f32).round()));
                Ok(Handled::Reply(json!({
                    "screen": self.screen_label(lp),
                    "gui_size": size,
                    "frame": widgets::generation(),
                    "widgets": widgets,
                })))
            }
            "click" => {
                let node = self.find_node(lp, id()?)?;
                if !node.enabled {
                    return Err(format!("widget {:?} is disabled", node.id).into());
                }
                let right = words.contains(&"right");
                let middle = words.contains(&"middle");
                if node.kind == Kind::Slot && !middle {
                    let slot = node.id.trim_start_matches("slot-");
                    let mut click = vec!["click-slot", slot];
                    click.extend(words.iter().filter(|w| matches!(**w, "right" | "shift")));
                    self.station_command(lp, &click)?;
                } else {
                    let (x, y) = (
                        node.rect[0] + node.rect[2] / 2.0,
                        node.rect[1] + node.rect[3] / 2.0,
                    );
                    // The middle button goes through the window's own
                    // events at the widget's centre, slots included.
                    let button = if middle {
                        MouseButton::Middle
                    } else if right {
                        MouseButton::Right
                    } else {
                        MouseButton::Left
                    };
                    self.synth_click(lp, event_loop, x, y, button)?;
                }
                self.client.ui_wait.0.clicked();
                Ok(Handled::Reply(
                    json!({ "ok": true, "clicked": node.id, "screen": self.screen_label(lp) }),
                ))
            }
            "set" => {
                let node = self.find_node(lp, id()?)?;
                let value: f32 = words
                    .get(2)
                    .ok_or("set ID VALUE: missing the value")?
                    .parse()
                    .map_err(|_| "set ID VALUE: the value is a number from 0 to 1")?;
                let Kind::Slider { track, .. } = node.kind else {
                    return Err(format!(
                        "widget {:?} is a {}; set moves sliders (click a button, type into a field)",
                        node.id,
                        node.kind.name()
                    )
                    .into());
                };
                if !node.enabled {
                    return Err(format!("widget {:?} is disabled", node.id).into());
                }
                // AbstractSliderButton.setValueFromMouse: (x - track start) / track width.
                let x = track[0] + value.clamp(0.0, 1.0) * track[1];
                let y = node.rect[1] + node.rect[3] / 2.0;
                self.synth_click(lp, event_loop, x, y, MouseButton::Left)?;
                self.client.ui_wait.0.clicked();
                Ok(Handled::Reply(
                    json!({ "ok": true, "set": node.id, "screen": self.screen_label(lp) }),
                ))
            }
            _ => Ok(Handled::No),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A game answers its socket before it draws: `ui` would read no widgets yet.
    #[test]
    fn widget_commands_wait_for_the_first_frame() {
        let wait = UiWait::default();
        assert!(wait.stale());
        widgets::end_frame(1);
        assert!(!wait.stale());
    }
}
