//! Starling: a phone's controllers. gilrs has no Android backend (its `default` platform opens
//! nothing), so on a phone the pads come from the game, which reads them from Android's input
//! events (crates/sunrise-client/src/android.rs) and offers them through `starling_pad_bridge`;
//! their rumble goes back to Android's vibrator of the pad. No DualSense output there:
//! sunrise-dualsense builds without HID on Android. The mod [`claim`]s the phone's controllers
//! when it starts, so the game's own pad (game/starling/pad.rs) leaves them to it.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use super::{Connection, Devices, HardwarePoll};
use crate::gamepad::{Device, GlyphStyle, PadState, Pulse};
use serde_json::{Value, json};
use starling_pad_bridge::{Reading, Source};

/// The phone's controllers met so far (Android's device id and what the game knows of each), and
/// the one in use.
#[derive(Default)]
pub(crate) struct Phone {
    known: Vec<(i32, Device)>,
    active: Option<i32>,
}

impl Phone {
    fn device(&self, id: i32) -> Option<&Device> {
        self.known.iter().find(|(k, _)| *k == id).map(|(_, d)| d)
    }
}

/// The mod plays the phone's controllers from its start (`client_setup`).
pub(crate) fn claim() {
    starling_pad_bridge::claim();
}

/// [`Devices::read`] on a phone.
pub(crate) fn read(devices: &mut Devices) -> HardwarePoll {
    match starling_pad_bridge::source() {
        Some(source) => poll(&mut devices.phone, source),
        None => HardwarePoll {
            state: PadState::default(),
            peaks: [[0.0; 2]; 2],
            active_changed: false,
            device: None,
            style: None,
            connections: Vec::new(),
        },
    }
}

/// The controller in use and its state. A controller is met when it is first used (the game hears
/// of a pad from its events); Android says nothing when one goes, so no disconnection is noticed.
fn poll(phone: &mut Phone, source: &Source) -> HardwarePoll {
    let before = phone.active;
    let reading = (source.active)();
    let mut connections = Vec::new();
    if let Some((id, _)) = reading
        && phone.device(id).is_none()
    {
        let controller = (source.describe)(id);
        let device = Device {
            name: controller.name,
            vendor: controller.vendor,
            product: controller.product,
        };
        log::info!("Controller connected: {}", device.name);
        connections.push(Connection::Connected(GlyphStyle::of_device(
            device.vendor,
            device.product,
        )));
        phone.known.push((id, device));
    }
    phone.active = reading.map(|(id, _)| id);
    let device = phone.active.and_then(|id| phone.device(id)).cloned();
    let state = reading.map(|(_, r)| state_of(r)).unwrap_or_default();
    HardwarePoll {
        state,
        // gilrs' peaks are the sticks' farthest between two polls; the game keeps only the last.
        peaks: [state.left, state.right],
        active_changed: phone.active != before,
        style: device
            .as_ref()
            .map(|d| GlyphStyle::of_device(d.vendor, d.product)),
        device,
        connections,
    }
}

/// A reading as the mod's pad state: the same buttons' bits (`starling_pad_bridge::BUTTONS`).
fn state_of(reading: Reading) -> PadState {
    PadState {
        buttons: reading.buttons,
        left: reading.left,
        right: reading.right,
        triggers: reading.triggers,
    }
}

/// [`Devices::vibrate`] on a phone: the pulse on the controller in use.
pub(crate) fn vibrate(devices: &Devices, pulse: Pulse) {
    if let (Some(source), Some(id)) = (starling_pad_bridge::source(), devices.phone.active) {
        (source.vibrate)(id, pulse.millis, pulse.strong, pulse.weak);
    }
}

/// [`Devices::status`] on a phone.
pub(crate) fn status(devices: &Devices) -> Value {
    let pads: Vec<Value> = devices
        .phone
        .known
        .iter()
        .map(|(id, device)| {
            json!({
                "name": device.name,
                "vendor": device.vendor,
                "product": device.product,
                "mapping_source": "android",
                "android_device": id,
                "active": devices.phone.active == Some(*id),
            })
        })
        .collect();
    json!({
        "backend": starling_pad_bridge::source().is_some(),
        "controllers": pads,
        "dualsense_output": Value::Null,
        "trigger_effects": Value::Null,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamepad::Button;

    #[test]
    fn the_buttons_have_the_bridges_bits() {
        assert_eq!(Button::ALL.map(Button::name), starling_pad_bridge::BUTTONS);
        for (i, button) in Button::ALL.into_iter().enumerate() {
            let mut state = PadState::default();
            state.set(button, true);
            assert_eq!(state.buttons, 1 << i, "{button:?}");
        }
    }

    #[test]
    fn a_controller_is_met_once_and_its_state_read() {
        fn active() -> Option<(i32, Reading)> {
            Some((
                12,
                Reading {
                    buttons: 1,
                    left: [0.5, -0.25],
                    right: [0.0, 1.0],
                    triggers: [0.0, 0.75],
                },
            ))
        }
        fn describe(_: i32) -> starling_pad_bridge::Controller {
            starling_pad_bridge::Controller {
                name: "Wireless Controller".to_owned(),
                vendor: Some(0x054c),
                product: Some(0x09cc),
            }
        }
        fn vibrate(_: i32, _: u32, _: f32, _: f32) {}
        let source = Source {
            active,
            describe,
            vibrate,
        };
        let mut phone = Phone::default();
        let first = poll(&mut phone, &source);
        assert!(first.active_changed);
        assert_eq!(
            first.connections,
            vec![Connection::Connected(GlyphStyle::PlayStation)]
        );
        assert!(first.state.held(Button::South));
        assert_eq!(first.state.left, [0.5, -0.25]);
        assert_eq!(first.state.triggers, [0.0, 0.75]);
        assert_eq!(first.style, Some(GlyphStyle::PlayStation));
        assert_eq!(first.peaks, [[0.5, -0.25], [0.0, 1.0]]);
        let again = poll(&mut phone, &source);
        assert!(!again.active_changed);
        assert!(again.connections.is_empty());
        assert_eq!(
            again.device.map(|d| d.name).as_deref(),
            Some("Wireless Controller")
        );
    }
}
