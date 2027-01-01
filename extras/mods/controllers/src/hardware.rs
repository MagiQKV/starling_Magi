//! Real controllers: gilrs input polling, SDL/HID layout fallbacks, and
//! DualSense HID output (rumble, adaptive triggers, lightbar, and HD haptics).
use crate::gamepad::{
    self, Button, Device, GlyphStyle, PadSettings, PadState, Pulse, Rumble, TriggerFeel,
};
use mod_api::{ClientHost, Hand, ItemStack};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub(crate) mod face_buttons;
pub(crate) mod hid_layout;
pub(crate) mod sdl_row;
// Starling: a phone's controllers, which the game gives (gilrs has no Android backend).
pub(crate) mod starling;
pub(crate) mod trigger_effects;
pub(crate) mod triggers;

/// A hardware or virtual connection change queued for the connect/disconnect notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    Connected(GlyphStyle),
    Disconnected { active: bool },
}

/// The controllers gilrs sees and the DualSense's output.
#[derive(Default)]
pub(crate) struct Devices {
    pub(crate) gilrs: Option<gilrs::Gilrs>,
    pub(crate) started: bool,
    /// The pads seen so far, so one already there when gilrs opens isn't news.
    pub(crate) known: Vec<gilrs::GamepadId>,
    /// The pad last touched; only its input counts.
    pub(crate) active: Option<gilrs::GamepadId>,
    /// Vibrations playing (an effect stops when dropped) and when they end.
    pub(crate) rumbles: Vec<(gilrs::ff::Effect, Instant)>,
    /// The active pad is a DualSense.
    pub(crate) dualsense: bool,
    /// Its own output over HID (rumble here; gilrs only reads it), started once this window
    /// has the pad in hand; dropped, it releases the pad.
    pub(crate) output: Option<sunrise_dualsense::Link>,
    /// Its HD haptics, on USB: looked for once each time the output opens.
    pub(crate) haptics: Option<sunrise_dualsense::haptics::Haptics>,
    pub(crate) haptics_tried: bool,
    /// What it was last told to show.
    pub(crate) shown: Option<sunrise_dualsense::device::State>,
    /// Starling: a phone's controllers (hardware/starling.rs).
    pub(crate) phone: starling::Phone,
}

/// Output of one hardware poll frame.
pub(crate) struct HardwarePoll {
    pub(crate) state: PadState,
    pub(crate) peaks: [[f32; 2]; 2],
    pub(crate) active_changed: bool,
    pub(crate) device: Option<Device>,
    pub(crate) style: Option<GlyphStyle>,
    pub(crate) connections: Vec<Connection>,
}

/// `pad status`'s line for a controller.
pub(crate) fn controller_status(
    id: gilrs::GamepadId,
    pad: &gilrs::Gamepad,
    active: Option<gilrs::GamepadId>,
) -> Value {
    let mapping_source = match pad.mapping_source() {
        gilrs::MappingSource::SdlMappings => "sdl",
        gilrs::MappingSource::Driver => "driver",
        gilrs::MappingSource::None => "none",
    };
    let uuid: String = pad.uuid().iter().map(|b| format!("{b:02x}")).collect();
    json!({
        "name": pad.name(),
        "vendor": pad.vendor_id(),
        "product": pad.product_id(),
        "mapping_source": mapping_source,
        "uuid": uuid,
        "active": active == Some(id),
    })
}

impl Devices {
    /// The hardware part of `pad status`.
    pub(crate) fn status(&self) -> Value {
        // Starling: a phone's controllers come from the game.
        if cfg!(target_os = "android") {
            return starling::status(self);
        }
        let pads: Vec<Value> = match &self.gilrs {
            Some(g) => g
                .gamepads()
                .map(|(id, p)| controller_status(id, &p, self.active))
                .collect(),
            None => Vec::new(),
        };
        json!({
            "backend": self.gilrs.is_some(),
            "controllers": pads,
            "dualsense_output": self.output.as_ref().and_then(|o| o.open()).map(|t| format!("{t:?}")),
            "trigger_effects": self.shown.map(|s| s.triggers),
        })
    }

    /// Open gilrs on first use. A platform without it (or Linux without udev) leaves hardware off.
    pub(crate) fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        self.gilrs = match gilrs_builder().build() {
            Ok(g) => {
                for (id, pad) in g.gamepads() {
                    log::info!("Controller connected: {}", pad.name());
                    self.known.push(id);
                }
                Some(g)
            }
            Err(gilrs::Error::NotImplemented(_)) => None,
            Err(e) => {
                log::warn!("Sunrise: controllers are unavailable: {e}");
                None
            }
        };
    }

    /// Drain gilrs' events and read the active pad (opening gilrs the first time).
    pub(crate) fn read(&mut self) -> HardwarePoll {
        // Starling: a phone's controllers come from the game.
        if cfg!(target_os = "android") {
            return starling::read(self);
        }
        self.start();
        let Some(gilrs) = self.gilrs.as_mut() else {
            return HardwarePoll {
                state: PadState::default(),
                peaks: [[0.0; 2]; 2],
                active_changed: false,
                device: None,
                style: None,
                connections: Vec::new(),
            };
        };
        let prev_active = self.active;
        let mut peaks = [[0.0; 2]; 2];
        let mut connections = Vec::new();
        while let Some(gilrs::Event { id, event, .. }) = gilrs.next_event() {
            use gilrs::EventType as E;
            if matches!(event, E::AxisChanged(..)) && self.active == Some(id) {
                keep_peaks(&mut peaks, sticks_of(&gilrs.gamepad(id)));
            }
            match event {
                E::Connected => {
                    log::info!("Controller connected: {}", gilrs.gamepad(id).name());
                    if !self.known.contains(&id) {
                        self.known.push(id);
                        let pad = gilrs.gamepad(id);
                        let style = GlyphStyle::of_device(pad.vendor_id(), pad.product_id());
                        connections.push(Connection::Connected(style));
                    }
                    if let Some(output) = &self.output {
                        output.scan();
                    }
                }
                E::Disconnected => {
                    log::info!("Controller disconnected: {}", gilrs.gamepad(id).name());
                    self.known.retain(|known| *known != id);
                    connections.push(Connection::Disconnected {
                        active: self.active == Some(id),
                    });
                    if self.active == Some(id) {
                        self.active = None;
                    }
                    if let Some(output) = &self.output {
                        output.scan();
                    }
                }
                E::ButtonPressed(..) => self.active = Some(id),
                E::AxisChanged(axis, value, _)
                    if axis_takes_over(axis, value, z_is_a_stick(&gilrs.gamepad(id))) =>
                {
                    self.active = Some(id)
                }
                E::ButtonChanged(_, value, _) if value > TAKEOVER => self.active = Some(id),
                _ => {}
            }
        }
        let active_changed = self.active != prev_active;
        let Some(pad) = self.active.and_then(|id| gilrs.connected_gamepad(id)) else {
            self.dualsense = gilrs.gamepads().any(|(_, pad)| is_dualsense(&pad));
            let device = gilrs.gamepads().next().map(|(_, pad)| device_of(&pad));
            return HardwarePoll {
                state: PadState::default(),
                peaks,
                active_changed,
                device,
                style: None,
                connections,
            };
        };
        let device = Some(device_of(&pad));
        let style = Some(GlyphStyle::of_device(pad.vendor_id(), pad.product_id()));
        self.dualsense = is_dualsense(&pad);
        HardwarePoll {
            state: state_of(&pad),
            peaks,
            active_changed,
            device,
            style,
            connections,
        }
    }

    /// Dropping the DualSense's output frees its triggers.
    pub(crate) fn output_off(&mut self) {
        self.output = None;
        self.haptics = None;
        self.haptics_tried = false;
        self.shown = None;
    }

    /// DualSense HID output while active, open, and window eligible.
    pub(crate) fn output_if_active(&self, has_window: bool) -> Option<&sunrise_dualsense::Link> {
        let output = self.output.as_ref()?;
        (self.dualsense && has_window && output.open().is_some()).then_some(output)
    }

    /// Per-frame DualSense output, haptics, and gilrs rumble cleanup.
    pub(crate) fn update_outputs(
        &mut self,
        host: &dyn ClientHost,
        settings: &PadSettings,
        in_use: bool,
        has_window: bool,
        breaking_hardness: Option<f32>,
    ) {
        if self.dualsense && in_use && has_window && self.output.is_none() {
            self.output = Some(sunrise_dualsense::Link::start());
        }
        self.update_haptics();
        self.update_show(host, settings, has_window, breaking_hardness);
        let now = Instant::now();
        self.rumbles.retain(|(_, end)| *end > now);
    }

    fn update_haptics(&mut self) {
        let usb =
            self.output.as_ref().and_then(|o| o.open()) == Some(sunrise_dualsense::Transport::Usb);
        if !usb {
            self.haptics = None;
            self.haptics_tried = false;
        } else if !self.haptics_tried {
            self.haptics_tried = true;
            if std::env::var_os("SUNRISE_DUALSENSE_HAPTICS").is_some_and(|v| v == "1")
                && std::env::var_os("SUNRISE_NO_AUDIO").is_none()
            {
                self.haptics = sunrise_dualsense::haptics::Haptics::open();
            }
        }
    }

    fn update_show(
        &mut self,
        host: &dyn ClientHost,
        settings: &PadSettings,
        has_window: bool,
        breaking_hardness: Option<f32>,
    ) {
        if self.output.is_none() {
            return;
        }
        let playing = self.dualsense && has_window && host.playing() && !host.is_paused();
        let (using, attacking) = if playing {
            trigger_feels(host, breaking_hardness)
        } else {
            (TriggerFeel::Free, TriggerFeel::Free)
        };
        let lightbar = match host.local_player() {
            Some(player) => {
                let living = player.body(host).and_then(|b| host.living(b.entity()));
                let max = living.and_then(|l| l.max_health(host)).unwrap_or(20.0);
                let health = living.and_then(|l| l.health(host)).unwrap_or(max) / max.max(1.0);
                settings.lightbar.colour(health, host.dimension())
            }
            None => self.shown.and_then(|s| s.lightbar),
        };
        let lights = settings.lightbar != gamepad::Lightbar::Off;
        let state = sunrise_dualsense::device::State {
            triggers: trigger_effects::effects(settings, using, attacking),
            lightbar: lightbar.filter(|_| lights),
            player_leds: lights.then_some(sunrise_dualsense::PLAYER_1),
        };
        if self.shown != Some(state)
            && let Some(output) = &self.output
        {
            if self.shown.map(|s| s.triggers) != Some(state.triggers) {
                log::debug!(
                    "DualSense trigger effect: intensity={:?} use={:?} attack={:?} L={:02x?} R={:02x?}",
                    settings.adaptive_triggers,
                    using,
                    attacking,
                    state.triggers[0],
                    state.triggers[1],
                );
            }
            output.set(state);
            self.shown = Some(state);
        }
    }

    /// Play a vibration on the active pad (DualSense haptics/report or gilrs force feedback).
    pub(crate) fn vibrate(&mut self, rumble: Rumble, pulse: Pulse, has_window: bool) {
        // Starling: a phone's controllers rumble through Android.
        if cfg!(target_os = "android") {
            starling::vibrate(self, pulse);
            return;
        }
        let level = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        if let Some(haptics) = self
            .haptics
            .as_ref()
            .filter(|_| self.output_if_active(has_window).is_some())
        {
            let steps = rumble.shape().into_iter().map(|step| {
                (
                    step.strong,
                    step.weak,
                    Duration::from_millis(u64::from(step.millis)),
                )
            });
            haptics.play(&steps.collect::<Vec<_>>());
            return;
        }
        if let Some(output) = self.output_if_active(has_window) {
            let steps = rumble.shape().into_iter().map(|step| {
                let length = Duration::from_millis(u64::from(step.millis));
                ([level(step.strong), level(step.weak)], length)
            });
            output.rumble(steps.collect());
            return;
        }
        let (Some(gilrs), Some(id)) = (self.gilrs.as_mut(), self.active) else {
            return;
        };
        if let Some(playing) = play_pulse(gilrs, id, pulse) {
            self.rumbles.push(playing);
        }
    }
}

/// Compute DualSense trigger feels from readable client player state.
pub(crate) fn trigger_feels(
    host: &dyn ClientHost,
    breaking_hardness: Option<f32>,
) -> (TriggerFeel, TriggerFeel) {
    let Some(player) = host.local_player() else {
        return (TriggerFeel::Free, TriggerFeel::Free);
    };
    let selected = player.selected_slot(host).unwrap_or(0) as u32;
    let mut main = None;
    let mut off = None;
    let _ = player.with_inventory(host, |inv| {
        main = inv.get(selected).and_then(|v| v.project());
        off = inv.get(40).and_then(|v| v.project());
    });
    let stack_for = |hand: Hand| match hand {
        Hand::Main => main.as_ref(),
        Hand::Off => off.as_ref(),
    };
    let using = match host.local_item_use() {
        Some(item_use) => match stack_for(item_use.hand) {
            Some(s) if s.item().id(host) == Some("minecraft:bow") => {
                TriggerFeel::Draw(gamepad::bow_power(item_use.ticks_used.max(0) as u32))
            }
            Some(s) if s.item().id(host) == Some("minecraft:trident") => {
                TriggerFeel::Draw(item_use.ticks_used as f32 / 10.0)
            }
            Some(s) if s.item().id(host) == Some("minecraft:crossbow") => {
                let total = (item_use.ticks_used + item_use.ticks_remaining).max(1);
                TriggerFeel::Draw(item_use.ticks_used as f32 / total as f32)
            }
            Some(s) if is_shield_like(host, s) => TriggerFeel::Brace,
            _ => TriggerFeel::Free,
        },
        None => idle_use_feel(host, player, main.as_ref(), off.as_ref()),
    };
    let creative = player.game_mode(host) == Some(mod_api::GameMode::Creative);
    let attacking = match breaking_hardness {
        Some(hardness) if !creative => TriggerFeel::Texture(hardness),
        _ => TriggerFeel::Free,
    };
    (using, attacking)
}

fn is_shield_like(host: &dyn ClientHost, stack: &ItemStack) -> bool {
    stack.item().id(host) == Some("minecraft:shield")
        || stack.components().is_some_and(|c| {
            c.as_nbt()
                .get(&mod_api::JavaString::from("minecraft:blocks_attacks"))
                .is_some()
        })
        || host
            .item_default_component(stack.item(), "minecraft:blocks_attacks")
            .is_some()
}

fn crossbow_is_charged(stack: &ItemStack) -> bool {
    stack
        .components()
        .and_then(|c| {
            c.as_nbt()
                .get(&mod_api::JavaString::from("minecraft:charged_projectiles"))
        })
        .is_some_and(|tag| !matches!(tag, mod_api::Tag::List(items) if items.is_empty()))
}

fn idle_use_feel(
    host: &dyn ClientHost,
    player: mod_api::PlayerRef,
    main: Option<&ItemStack>,
    off: Option<&ItemStack>,
) -> TriggerFeel {
    let Some(body) = player.body(host) else {
        return TriggerFeel::Free;
    };
    let entity = body.entity();
    let gliding = host
        .living(entity)
        .and_then(|l| l.is_gliding(host))
        .unwrap_or(false);
    let mount = entity
        .vehicle(host)
        .and_then(|v| v.kind(host))
        .and_then(|k| k.id(host))
        .map(|r| r.as_str().to_owned())
        .unwrap_or_default();
    let feel = |stack: Option<&ItemStack>| match stack.and_then(|s| Some((s, s.item().id(host)?))) {
        Some((s, "minecraft:crossbow")) if crossbow_is_charged(s) => TriggerFeel::Click,
        Some((_, "minecraft:firework_rocket")) if gliding => TriggerFeel::Boost,
        Some((_, "minecraft:carrot_on_a_stick")) if mount == "minecraft:pig" => TriggerFeel::Boost,
        Some((_, "minecraft:warped_fungus_on_a_stick")) if mount == "minecraft:strider" => {
            TriggerFeel::Boost
        }
        Some((s, _)) if is_shield_like(host, s) => {
            let group = host.item_cooldown_group(s);
            if player.has_item_cooldown(host, &group).unwrap_or(false) {
                TriggerFeel::Locked
            } else {
                TriggerFeel::Brace
            }
        }
        _ => TriggerFeel::Free,
    };
    match feel(main) {
        TriggerFeel::Free => feel(off),
        active => active,
    }
}

pub(crate) fn gilrs_button(button: Button) -> gilrs::Button {
    use gilrs::Button as G;
    match button {
        Button::South => G::South,
        Button::East => G::East,
        Button::West => G::West,
        Button::North => G::North,
        Button::LeftBumper => G::LeftTrigger,
        Button::RightBumper => G::RightTrigger,
        Button::LeftTrigger => G::LeftTrigger2,
        Button::RightTrigger => G::RightTrigger2,
        Button::Select => G::Select,
        Button::Start => G::Start,
        Button::LeftStick => G::LeftThumb,
        Button::RightStick => G::RightThumb,
        Button::DPadUp => G::DPadUp,
        Button::DPadDown => G::DPadDown,
        Button::DPadLeft => G::DPadLeft,
        Button::DPadRight => G::DPadRight,
    }
}

pub(crate) fn is_dualsense(pad: &gilrs::Gamepad) -> bool {
    matches!((pad.vendor_id(), pad.product_id()),
        (Some(vendor), Some(product)) if sunrise_dualsense::is_dualsense(vendor, product))
}

/// SDL rows gilrs' bundled DB is missing (or only ships for Windows).
pub(crate) const EXTRA_SDL_MAPPINGS: &str = concat!(
    "03000000c82d00001260000011010000,8BitDo Ultimate 2,a:b0,b:b1,back:b10,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b12,leftshoulder:b6,leftstick:b13,lefttrigger:a5,leftx:a0,lefty:a1,paddle1:b17,paddle2:b16,paddle3:b2,paddle4:b5,rightshoulder:b7,rightstick:b14,righttrigger:a4,rightx:a2,righty:a3,start:b11,x:b3,y:b4,platform:Linux,\n",
    "05000000c82d00001260000001000000,8BitDo Ultimate 2,a:b0,b:b1,back:b10,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b12,leftshoulder:b6,leftstick:b13,lefttrigger:a5,leftx:a0,lefty:a1,paddle1:b17,paddle2:b16,paddle3:b2,paddle4:b5,rightshoulder:b7,rightstick:b14,righttrigger:a4,rightx:a2,righty:a3,start:b11,x:b3,y:b4,platform:Linux,\n",
    "03000000c82d00000b31000014010000,8BitDo Ultimate 2,a:b0,b:b1,back:b6,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b8,leftshoulder:b4,leftstick:b9,lefttrigger:a2,leftx:a0,lefty:a1,rightshoulder:b5,rightstick:b10,righttrigger:a5,rightx:a3,righty:a4,start:b7,x:b2,y:b3,platform:Linux,\n",
);

pub(crate) fn play_pulse(
    gilrs: &mut gilrs::Gilrs,
    id: gilrs::GamepadId,
    pulse: Pulse,
) -> Option<(gilrs::ff::Effect, Instant)> {
    if !gilrs
        .connected_gamepad(id)
        .is_some_and(|g| g.is_ff_supported())
    {
        return None;
    }
    use gilrs::ff::{BaseEffect, BaseEffectType, EffectBuilder, Repeat, Replay, Ticks};
    let length = Ticks::from_ms(pulse.millis);
    let motor = |kind| BaseEffect {
        kind,
        scheduling: Replay {
            play_for: length,
            ..Default::default()
        },
        envelope: Default::default(),
    };
    let magnitude = |v: f32| (v.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16;
    let effect = EffectBuilder::new()
        .add_effect(motor(BaseEffectType::Strong {
            magnitude: magnitude(pulse.strong),
        }))
        .add_effect(motor(BaseEffectType::Weak {
            magnitude: magnitude(pulse.weak),
        }))
        .repeat(Repeat::For(length))
        .gamepads(&[id])
        .finish(gilrs);
    match effect.and_then(|e| e.play().map(|()| e)) {
        Ok(effect) => Some((
            effect,
            Instant::now() + Duration::from_millis(u64::from(pulse.millis) + 50),
        )),
        Err(e) => {
            log::debug!("Sunrise: controller vibration: {e}");
            None
        }
    }
}

pub(crate) fn gilrs_builder() -> gilrs::GilrsBuilder {
    gilrs::GilrsBuilder::new().add_mappings(EXTRA_SDL_MAPPINGS)
}

pub(crate) fn keep_peaks(peaks: &mut [[f32; 2]; 2], sticks: [[f32; 2]; 2]) {
    use crate::radial::stick_length;
    for (peak, stick) in peaks.iter_mut().zip(sticks) {
        if stick_length(stick) > stick_length(*peak) {
            *peak = stick;
        }
    }
}

pub(crate) const TAKEOVER: f32 = 0.5;

pub(crate) fn z_is_a_stick(pad: &gilrs::Gamepad) -> bool {
    hid_layout::right_stick_on_z(pad)
        || (pad.mapping_source() != gilrs::MappingSource::SdlMappings
            && (pad.vendor_id(), pad.product_id())
                == (
                    Some(gamepad::BITDO_ULTIMATE2_VID_PID.0),
                    Some(gamepad::BITDO_ULTIMATE2_VID_PID.1),
                ))
}

pub(crate) fn axis_takes_over(axis: gilrs::Axis, value: f32, z_is_a_stick: bool) -> bool {
    use gilrs::Axis as A;
    match axis {
        A::LeftZ | A::RightZ if z_is_a_stick => value.abs() > TAKEOVER,
        A::LeftZ | A::RightZ | A::Unknown => value > TAKEOVER,
        _ => value.abs() > TAKEOVER,
    }
}

pub(crate) fn device_of(pad: &gilrs::Gamepad) -> Device {
    Device {
        name: pad.name().to_owned(),
        vendor: pad.vendor_id(),
        product: pad.product_id(),
    }
}

pub(crate) fn state_of(pad: &gilrs::Gamepad) -> PadState {
    let mut state = PadState::default();
    let crossed = face_buttons::crossed(pad);
    for button in Button::ALL {
        if !matches!(button, Button::LeftTrigger | Button::RightTrigger) {
            let named = face_buttons::named(gilrs_button(button), crossed);
            state.set(button, pad.is_pressed(named));
        }
    }
    [state.left, state.right] = sticks_of(pad);
    state.triggers = triggers::triggers(pad);
    state
}

pub(crate) fn sticks_of(pad: &gilrs::Gamepad) -> [[f32; 2]; 2] {
    let axis = |a| pad.value(a);
    use gilrs::Axis as A;
    let sdl_mapped = pad.mapping_source() == gilrs::MappingSource::SdlMappings;
    let (left, right) = gamepad::stick_axes(
        [axis(A::LeftStickX), axis(A::LeftStickY)],
        [axis(A::RightStickX), axis(A::RightStickY)],
        axis(A::LeftZ),
        pad.vendor_id(),
        pad.product_id(),
        sdl_mapped,
    );
    let (left, right) = sdl_row::sticks(pad, left, right);
    let right = if hid_layout::right_stick_on_z(pad) {
        hid_layout::right_stick([axis(A::LeftZ), axis(A::RightZ)])
    } else {
        right
    };
    [left, right]
}

#[cfg(test)]
mod takeover_tests {
    use super::*;
    use gilrs::Axis as A;

    #[test]
    fn z_axes_at_rest_never_steal_active_pad() {
        assert!(!axis_takes_over(A::LeftZ, -1.0, false));
        assert!(!axis_takes_over(A::RightZ, -1.0, false));
        assert!(!axis_takes_over(A::Unknown, -1.0, false));
        assert!(axis_takes_over(A::LeftZ, 0.8, false));
        assert!(axis_takes_over(A::RightZ, 0.8, false));
        assert!(axis_takes_over(A::LeftZ, -0.8, true));
        assert!(axis_takes_over(A::RightZ, -0.8, true));
        assert!(axis_takes_over(A::LeftStickX, -0.8, false));
        assert!(!axis_takes_over(A::LeftStickX, 0.2, false));
    }
}
