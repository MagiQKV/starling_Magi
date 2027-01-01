//! The radial menu in play (`radial.rs` has its rules, `radial_overlay.rs` draws it):
//! what opens and closes it, what the pad's presses do while it is open, and what a commit runs.
use crate::canvas_kit::{self, Clock, HudRoom};
use crate::gamepad::{
    self, Button, MenuJob, PadSettings, PadState, RadialMode, RadialStick, Rumble,
};
use crate::pad_glyph::{Glyph, Glyphs};
use crate::radial::{self, RadialAction, RadialMenu, Slot};
use crate::radial_overlay::{self, Dial, Look, Seen, Toggles, View};
use mod_api::{CameraType, ClientHost, GuiCanvas, HudMode, Narration, SoundPlay, Text};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::Instant;

/// The D-pad's buttons, which settle after the menu closes on a D-pad opener.
const DPAD: [Button; 4] = [
    Button::DPadUp,
    Button::DPadDown,
    Button::DPadLeft,
    Button::DPadRight,
];

/// How many of the radial menu's last actions `/pad status` lists.
pub(crate) const RADIAL_RUNS_KEPT: usize = 16;

/// The volume of a UI button's click (`AbstractButton.playDownSound`).
pub(crate) const UI_CLICK_VOLUME: f32 = 0.25;

/// The hub's reasons a slot can't run (language keys).
const WHY_QUICK_ACTIONS: &str = "sunrise.radial.why.quick_actions";
const WHY_SOCIAL: &str = "sunrise.radial.why.social";

/// What the radial menu ran: how many actions in all, and the last few, last one last.
#[derive(Default)]
pub(crate) struct RadialRuns {
    pub(crate) count: u64,
    pub(crate) last: VecDeque<&'static str>,
}

impl RadialRuns {
    pub(crate) fn push(&mut self, action: &'static str) {
        self.count += 1;
        if self.last.len() == RADIAL_RUNS_KEPT {
            self.last.pop_front();
        }
        self.last.push_back(action);
    }
}

/// One step of a poll's button changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PollStep {
    /// A release held back from the poll before, until a simulation tick had passed.
    Late(Button),
    Edge(Button, bool),
}

/// The order a poll acts on its changes in: the releases held back first, then this poll's
/// presses and releases. While the radial menu is open its presses come before every release, the
/// held-back ones too: B in the same poll as the opener's release (however late) still cancels.
pub(crate) fn poll_order(
    late: Vec<Button>,
    edges: Vec<(Button, bool)>,
    radial_open: bool,
) -> Vec<PollStep> {
    let late = late.into_iter().map(PollStep::Late);
    let edges = edges.into_iter().map(|(b, down)| PollStep::Edge(b, down));
    if !radial_open {
        return late.chain(edges).collect();
    }
    let (presses, releases): (Vec<_>, Vec<_>) =
        edges.partition(|step| matches!(step, PollStep::Edge(_, true)));
    presses.into_iter().chain(late).chain(releases).collect()
}

/// Runtime state of the radial wheel while playing.
#[derive(Default)]
pub(crate) struct RadialRuntime {
    pub(crate) menu: RadialMenu,
    pub(crate) runs: RadialRuns,
    pub(crate) look: Look,
    pub(crate) settle: radial::DpadSettle,
    pub(crate) page_said: bool,
    pub(crate) said: radial::Settle<(usize, usize)>,
    pub(crate) rumble_due: Option<(Instant, Rumble)>,
    pub(crate) either: Option<usize>,
    pub(crate) over: [bool; 2],
    pub(crate) rested: [bool; 2],
}

impl RadialRuntime {
    /// Whether the radial menu selects with this stick (0 left, 1 right): while it is open that
    /// stick neither walks nor turns the view.
    pub(crate) fn selects(&self, settings: &PadSettings, stick: usize) -> bool {
        match settings.radial_stick {
            RadialStick::Right => stick == 1,
            RadialStick::Left => stick == 0,
            RadialStick::Either => true,
        }
    }

    fn tilts(settings: &PadSettings) -> [radial::Tilt; 2] {
        [settings.move_deadzone, settings.look_deadzone].map(radial::Tilt::for_deadzone)
    }

    pub(crate) fn selector(
        &self,
        settings: &PadSettings,
        state: &PadState,
        peaks: [[f32; 2]; 2],
    ) -> (usize, [f32; 2], [f32; 2], radial::Tilt) {
        let index = match settings.radial_stick {
            RadialStick::Right => 1,
            RadialStick::Left => 0,
            RadialStick::Either => self.either.unwrap_or(1),
        };
        let stick = [state.left, state.right][index];
        (index, stick, peaks[index], Self::tilts(settings)[index])
    }

    fn follow_either(&mut self, settings: &PadSettings, state: &PadState, peaks: [[f32; 2]; 2]) {
        let tilts = Self::tilts(settings);
        let sticks = [state.left, state.right];
        let open = self.menu.is_open();
        for i in 0..2 {
            if radial::stick_length(sticks[i]) < tilts[i].rest {
                self.rested[i] = true;
            }
            let reach = radial::stick_length(sticks[i]).max(radial::stick_length(peaks[i]));
            let over = reach >= tilts[i].select;
            let may = !open || self.rested[i];
            if over && !self.over[i] && may {
                let before = self.either.replace(i).unwrap_or(1);
                if open && before != i {
                    self.menu.took_over();
                }
            }
            self.over[i] = over;
        }
    }

    /// Screens, the on-screen keyboard and overlays come first; world must be playing and unpaused.
    pub(crate) fn can_open(host: &dyn ClientHost, osk_open: bool) -> bool {
        if osk_open || host.observed_screen_id().is_some() || !host.playing() || host.is_paused() {
            return false;
        }
        let Some(player) = host.local_player() else {
            return false;
        };
        let sleeping = player
            .body(host)
            .and_then(|b| host.living(b.entity()))
            .and_then(|living| living.is_sleeping(host))
            .unwrap_or(false);
        !sleeping
    }

    pub(crate) fn open(&mut self, settings: &PadSettings, state: &PadState, peaks: [[f32; 2]; 2]) {
        let tilts = Self::tilts(settings);
        let sticks = [state.left, state.right];
        self.rested = std::array::from_fn(|i| radial::stick_length(sticks[i]) < tilts[i].rest);
        let (index, stick, _, tilt) = self.selector(settings, state, peaks);
        self.menu.open(index, stick, tilt, Instant::now());
        self.page_said = false;
        self.said.reset();
    }

    pub(crate) fn why(host: &dyn ClientHost, action: RadialAction) -> Option<&'static str> {
        let is_multiplayer = host
            .client_session()
            .client_server()
            .is_some_and(|s| !s.integrated_local || s.is_lan);
        match action {
            // Vanilla Quick Actions (`Minecraft.getQuickActionsDialog`) opens when the synced
            // `minecraft:dialog` registry's `minecraft:quick_actions` tag is non-empty.
            RadialAction::QuickActions if !Self::has_quick_actions(host) => Some(WHY_QUICK_ACTIONS),
            RadialAction::SocialInteractions if !is_multiplayer => Some(WHY_SOCIAL),
            _ => None,
        }
    }

    fn has_quick_actions(host: &dyn ClientHost) -> bool {
        use std::sync::LazyLock;
        static DIALOG_REGISTRY: LazyLock<mod_api::Identifier> =
            LazyLock::new(|| mod_api::Identifier::parse("minecraft:dialog").expect("valid id"));
        static QUICK_ACTIONS_TAG: LazyLock<mod_api::Identifier> = LazyLock::new(|| {
            mod_api::Identifier::parse("minecraft:quick_actions").expect("valid id")
        });
        matches!(
            host.tags().registry_tag(&DIALOG_REGISTRY, &QUICK_ACTIONS_TAG),
            mod_api::TagMembers::Members(entries) if !entries.is_empty()
        )
    }

    pub(crate) fn runs_now(host: &dyn ClientHost, action: RadialAction) -> bool {
        Self::why(host, action).is_none()
    }

    pub(crate) fn available_on(
        host: &dyn ClientHost,
        settings: &PadSettings,
        page: usize,
    ) -> [bool; radial::SLOTS] {
        settings.radial.page(page).slots().map(|slot| match slot {
            Slot::Empty => true,
            Slot::Action(action) => Self::runs_now(host, *action),
            Slot::Missing(_) => false,
        })
    }

    pub(crate) fn available(
        &self,
        host: &dyn ClientHost,
        settings: &PadSettings,
    ) -> [bool; radial::SLOTS] {
        Self::available_on(host, settings, self.menu.page())
    }

    fn fills(&self, host: &dyn ClientHost, settings: &PadSettings, slot: usize) -> bool {
        let page = settings.radial.page(self.menu.page());
        !page.slot(slot).is_empty() && self.available(host, settings)[slot]
    }

    /// Update radial wheel state each frame; returns optional rumble to fire and whether it
    /// auto-cancelled.
    pub(crate) fn frame(
        &mut self,
        host: &mut dyn ClientHost,
        settings: &PadSettings,
        state: &mut PadState,
        peaks: &mut [[f32; 2]; 2],
        blocked_sticks: &mut [bool; 2],
        held_drop: &mut Option<gamepad::HeldDrop>,
        osk_open: bool,
    ) -> Vec<Rumble> {
        let mut rumbles = Vec::new();
        let now = Instant::now();
        self.menu.sample([state.left, state.right], now);
        if settings.radial_stick == RadialStick::Either {
            self.follow_either(settings, state, *peaks);
        }
        let (_, stick, peak, tilt) = self.selector(settings, state, *peaks);
        if let Some((at, rumble)) = self.rumble_due
            && now >= at
        {
            self.rumble_due = None;
            rumbles.push(rumble);
        }
        if self.menu.is_open() {
            if !Self::can_open(host, osk_open) {
                self.cancel(settings, state, peaks, blocked_sticks, held_drop);
            } else {
                let was = self.menu.selected();
                self.menu.update_with_peak(stick, peak, tilt, now);
                let selected = self.menu.selected();
                if selected != was && selected.is_some_and(|slot| self.fills(host, settings, slot))
                {
                    rumbles.push(Rumble::RadialSlot);
                }
                self.narrate(host, settings, now);
            }
        }
        let seen = self.menu.shown(now).then(|| Seen {
            page: self.menu.page(),
            selected: self.menu.selected(),
            waiting: self.menu.waiting(),
        });
        self.look.observe(seen, now);
        rumbles
    }

    fn narrate(&mut self, host: &mut dyn ClientHost, settings: &PadSettings, now: Instant) {
        if !self.menu.shown(now) {
            return;
        }
        let page = self.menu.page();
        if !std::mem::replace(&mut self.page_said, true) {
            let name = radial_overlay::page_label(host, settings.radial.page(page));
            let _ = host.narrate(&Text::literal(name), Narration::Now);
        }
        let at = self.menu.selected().map(|slot| (page, slot));
        if let Some((page, slot)) = self.said.poll(at, now) {
            let slot = settings.radial.page(page).slot(slot);
            let caption = radial_overlay::slot_caption(host, slot)
                .unwrap_or_else(|| canvas_kit::tr(host, "sunrise.radial.empty"));
            let _ = host.narrate(&Text::literal(caption), Narration::Now);
        }
    }

    /// Turn pages forward or backward; returns optional immediate rumble.
    pub(crate) fn turn(
        &mut self,
        settings: &PadSettings,
        state: &PadState,
        peaks: [[f32; 2]; 2],
        forward: bool,
    ) -> Option<Rumble> {
        let (_, stick, _, tilt) = self.selector(settings, state, peaks);
        let pages = settings.radial.len();
        let wrapped = self.menu.turn_page(forward, stick, tilt, pages)?;
        self.look.turned(forward);
        if wrapped {
            self.rumble_due = Some((Instant::now() + radial::WRAP_TICK_GAP, Rumble::RadialWrap));
        }
        self.page_said = false;
        self.said.reset();
        Some(Rumble::RadialPage)
    }

    /// Close without running any action.
    pub(crate) fn cancel(
        &mut self,
        settings: &PadSettings,
        state: &mut PadState,
        peaks: &mut [[f32; 2]; 2],
        blocked_sticks: &mut [bool; 2],
        held_drop: &mut Option<gamepad::HeldDrop>,
    ) {
        if self.menu.is_open() {
            let selecting = self.selector(settings, state, *peaks).0;
            self.menu.cancel();
            self.on_closed(selecting, settings, state, peaks, blocked_sticks, held_drop);
        }
    }

    /// Commit the selected slot (if any). Returns `(action_to_run, rumble_if_empty_aimed)`.
    pub(crate) fn commit(
        &mut self,
        host: &dyn ClientHost,
        settings: &PadSettings,
        state: &mut PadState,
        peaks: &mut [[f32; 2]; 2],
        blocked_sticks: &mut [bool; 2],
        held_drop: &mut Option<gamepad::HeldDrop>,
        by_a: bool,
    ) -> (Option<RadialAction>, Option<Rumble>) {
        let page = self.menu.page();
        let aimed = self.menu.aimed();
        let selecting = self.selector(settings, state, *peaks).0;
        let now = Instant::now();
        let slot = if by_a {
            self.menu.commit_settled(now)
        } else {
            self.menu.commit(now)
        };
        self.on_closed(selecting, settings, state, peaks, blocked_sticks, held_drop);
        let action = slot
            .and_then(|slot| settings.radial.page(page).slot(slot).action())
            .filter(|action| {
                Self::runs_now(host, *action) || *action == RadialAction::SocialInteractions
            });
        let Some(action) = action else {
            return (None, aimed.then_some(Rumble::RadialNothing));
        };
        self.runs.push(action.id());
        if let Some(slot) = slot {
            self.look.ran(slot);
        }
        let sound = SoundPlay::ui("minecraft:ui.button.click").with_volume(UI_CLICK_VOLUME);
        let _ = host.play_local_sound(&sound, 0);
        if matches!(action, RadialAction::Screenshot | RadialAction::ToggleGui) {
            self.look.cut();
        }
        (Some(action), None)
    }

    /// Release of opener button. Returns `(action_to_run, rumble_if_empty)`.
    pub(crate) fn release_opener(
        &mut self,
        host: &dyn ClientHost,
        settings: &PadSettings,
        state: &mut PadState,
        peaks: &mut [[f32; 2]; 2],
        blocked_sticks: &mut [bool; 2],
        held_drop: &mut Option<gamepad::HeldDrop>,
    ) -> (Option<RadialAction>, Option<Rumble>) {
        if !self.menu.is_open() {
            return (None, None);
        }
        if settings.radial_mode == RadialMode::Toggle && !self.menu.latched() {
            self.menu.latch();
            return (None, None);
        }
        self.commit(
            host,
            settings,
            state,
            peaks,
            blocked_sticks,
            held_drop,
            false,
        )
    }

    /// Handle a button press while radial menu is open.
    /// Returns `(consumed, action_to_run, optional_rumble)`.
    pub(crate) fn button_down(
        &mut self,
        host: &dyn ClientHost,
        settings: &PadSettings,
        state: &mut PadState,
        peaks: &mut [[f32; 2]; 2],
        blocked_sticks: &mut [bool; 2],
        held_drop: &mut Option<gamepad::HeldDrop>,
        button: Button,
    ) -> (bool, Option<RadialAction>, Option<Rumble>) {
        let opener = settings.binding(gamepad::RADIAL);
        let toggle = settings.radial_mode == RadialMode::Toggle;
        let bumpers = [Button::LeftBumper, Button::RightBumper];
        match button {
            b if Some(b) == opener => {
                if self.menu.latched() {
                    let (act, rum) = self.commit(
                        host,
                        settings,
                        state,
                        peaks,
                        blocked_sticks,
                        held_drop,
                        false,
                    );
                    return (true, act, rum);
                }
                (true, None, None)
            }
            Button::South if toggle => {
                let (act, rum) = self.commit(
                    host,
                    settings,
                    state,
                    peaks,
                    blocked_sticks,
                    held_drop,
                    true,
                );
                (true, act, rum)
            }
            b if bumpers.contains(&b) => {
                let forward = opener.is_some_and(|o| bumpers.contains(&o)) || b == bumpers[1];
                let rum = self.turn(settings, state, *peaks, forward);
                (true, None, rum)
            }
            Button::East | Button::Start => {
                self.cancel(settings, state, peaks, blocked_sticks, held_drop);
                (true, None, None)
            }
            Button::LeftTrigger | Button::RightTrigger => {
                self.cancel(settings, state, peaks, blocked_sticks, held_drop);
                (false, None, None)
            }
            _ => (true, None, None),
        }
    }

    fn on_closed(
        &mut self,
        selecting: usize,
        settings: &PadSettings,
        state: &mut PadState,
        peaks: &mut [[f32; 2]; 2],
        blocked_sticks: &mut [bool; 2],
        held_drop: &mut Option<gamepad::HeldDrop>,
    ) {
        let now = Instant::now();
        let either = settings.radial_stick == RadialStick::Either;
        for i in 0..2 {
            if i != selecting && !either {
                continue;
            }
            let deadzone = [settings.move_deadzone, settings.look_deadzone][i];
            let stick = [state.left, state.right][i];
            if gamepad::radial(stick, deadzone) != [0.0; 2] {
                blocked_sticks[i] = true;
                peaks[i] = [0.0; 2];
                match i {
                    0 => state.left = [0.0; 2],
                    _ => state.right = [0.0; 2],
                }
            }
        }
        if held_drop.is_some() {
            let delay = std::time::Duration::from_secs_f32(settings.repeat_delay);
            *held_drop = Some(gamepad::HeldDrop::new(now, delay));
        }
        if settings
            .binding(gamepad::RADIAL)
            .is_some_and(|b| DPAD.contains(&b))
        {
            self.settle.closed(now);
        }
    }

    pub(crate) fn settling(
        &self,
        settings: &PadSettings,
        state: &PadState,
        button: Button,
    ) -> bool {
        let opener = settings.binding(gamepad::RADIAL);
        let held = opener.is_some_and(|o| state.held(o));
        DPAD.contains(&button)
            && self
                .settle
                .quiet(opener == Some(button), held, Instant::now())
    }

    pub(crate) fn button_up(&mut self, settings: &PadSettings, button: Button) {
        if settings.binding(gamepad::RADIAL) == Some(button) {
            self.settle.opener_up(Instant::now());
        }
    }

    pub(crate) fn page_keys(settings: &PadSettings, glyphs: Glyphs) -> [Option<Glyph>; 2] {
        let opener = settings.binding(gamepad::RADIAL);
        let [back, on] = [MenuJob::PagePrev, MenuJob::PageNext];
        match opener {
            Some(Button::LeftBumper) => [None, Some(Glyph::menu(on, glyphs))],
            Some(Button::RightBumper) => [None, Some(Glyph::menu(back, glyphs))],
            _ => [
                Some(Glyph::menu(back, glyphs)),
                Some(Glyph::menu(on, glyphs)),
            ],
        }
    }

    pub(crate) fn drawn(&self, host: &dyn ClientHost, clock: Clock) -> Option<Seen> {
        if !self.look.open() && host.observed_screen_id().is_some() {
            return None;
        }
        self.look.showing(clock)
    }

    pub(crate) fn shown(&self) -> bool {
        self.look.open()
    }

    pub(crate) fn draw(
        &self,
        canvas: &mut dyn GuiCanvas,
        host: &dyn ClientHost,
        settings: &PadSettings,
        glyphs: Glyphs,
        clock: Clock,
    ) {
        let Some(seen) = self.drawn(host, clock) else {
            return;
        };
        let page = settings.radial.page(seen.page);
        let why = page.slots().map(|slot| match slot {
            Slot::Action(action) => Self::why(host, *action),
            _ => None,
        });
        let toggles = Toggles {
            view: match host.camera_type() {
                CameraType::FirstPerson => View::FirstPerson,
                CameraType::ThirdPersonBack => View::ThirdPersonBack,
                CameraType::ThirdPersonFront => View::ThirdPersonFront,
            },
            hud_hidden: host.hud_mode() != HudMode::AllVisible,
            cinematic: host.input_options().smooth_camera,
        };
        let backing = (host
            .gui_options()
            .background_color(radial_overlay::CHIP_BACKING)
            >> 24) as u8;
        let [w, h] = canvas.size();
        let room = HudRoom::from_host(host, w, h);
        let dial = Dial {
            pages: &settings.radial,
            seen,
            available: Self::available_on(host, settings, seen.page),
            why,
            toggles,
            page_keys: Self::page_keys(settings, glyphs),
            cancel: Glyph::menu(MenuJob::Back, glyphs),
            backing,
            room: &room,
        };
        radial_overlay::draw_overlay(host, canvas, &dial, &self.look, clock, &|id| {
            mod_api::Identifier::parse(id)
                .ok()
                .and_then(|ident| host.item_key(&ident))
        });
    }

    pub(crate) fn status(
        &self,
        host: &dyn ClientHost,
        settings: &PadSettings,
        state: &PadState,
        peaks: [[f32; 2]; 2],
        glyphs: Glyphs,
        clock: Clock,
    ) -> Value {
        let page = settings.radial.page(self.menu.page());
        json!({
            "open": self.menu.is_open(),
            "latched": self.menu.latched(),
            "page": self.menu.page(),
            "pages": settings.radial.len(),
            "name": radial_overlay::page_label(host, page),
            "slots": page.slots().map(|slot| (!slot.is_empty()).then(|| slot.id())),
            "available": self.available(host, settings),
            "selected": self.menu.selected(),
            "aimed": self.menu.aimed(),
            "shown": self.menu.shown(Instant::now()),
            "drawn": self.drawn(host, clock).is_some(),
            "glyphs": {
                "pages": Self::page_keys(settings, glyphs).map(|key| key.map(|g| g.label())),
                "cancel": Glyph::menu(MenuJob::Back, glyphs).label(),
            },
            "waiting": self.menu.waiting(),
            "selecting": self.selector(settings, state, peaks).0,
            "mode": settings.radial_mode.name(),
            "stick": settings.radial_stick.name(),
            "runs": self.runs.last,
            "run_count": self.runs.count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_in_the_poll_of_a_held_back_opener_release_comes_first_while_open() {
        let late = vec![Button::DPadRight];
        let edges = vec![(Button::East, true), (Button::South, false)];
        assert_eq!(
            poll_order(late.clone(), edges.clone(), true),
            [
                PollStep::Edge(Button::East, true),
                PollStep::Late(Button::DPadRight),
                PollStep::Edge(Button::South, false),
            ]
        );
        assert_eq!(
            poll_order(late, edges, false),
            [
                PollStep::Late(Button::DPadRight),
                PollStep::Edge(Button::East, true),
                PollStep::Edge(Button::South, false),
            ]
        );
    }
}
