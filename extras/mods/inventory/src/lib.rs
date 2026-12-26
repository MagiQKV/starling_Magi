//! Sunrise Inventory — built-in typed-API client mod (`sunrise_inventory`).
//!
//! Moves Mouse Tweaks-style inventory dragging, scroll-wheel transfers, and
//! inventory sorting out of the engine onto the typed mod API. Off by default
//! (`default_enabled = false`); toggled from the launcher's Sunrise Extras menu
//! with zero rebuild.
pub mod plan;
pub mod settings;
pub mod sorting;
pub mod tweaks;

use crate::settings::InventorySettings;
use crate::tweaks::TweaksState;
use mod_api::{
    ClientHost, ClientSetupContext, ClientSetupEvent, ClientTickPreEvent, Flow, MenuRef, Registrar,
    RegistrationContext, ScreenClosingEvent, ScreenKeyPressedPreEvent,
    ScreenMouseButtonPressedPreEvent, ScreenMouseButtonReleasedPreEvent,
    ScreenMouseDraggedPreEvent, ScreenMouseScrolledPostEvent, ScreenRenderForegroundEvent,
};
use std::sync::Mutex;

/// Built-in mod identifier (matches `id` in `sunrise-mod.toml`).
pub const MOD_ID: &str = "sunrise_inventory";
/// Embedded `sunrise-mod.toml` — single source of truth for `sunrise_game::BuiltInMod`.
pub const MANIFEST_TOML: &str = include_str!("../sunrise-mod.toml");

#[derive(Default)]
struct State {
    settings: InventorySettings,
    tweaks: TweaksState,
}

pub struct InventoryMod {
    state: Mutex<State>,
}

impl InventoryMod {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State::default()),
        }
    }
}

impl Default for InventoryMod {
    fn default() -> Self {
        Self::new()
    }
}

/// Entry point discovered by `sunrise-official/build.rs`.
pub fn mod_hooks() -> Box<dyn mod_api::Hooks> {
    Box::new(InventoryMod::new())
}

fn live_menu(host: &dyn ClientHost) -> Option<MenuRef> {
    host.local_player()?.container_menu(host)
}

/// Menu-order slot index under `mouse`, matching vanilla
/// `AbstractContainerScreen.isHovering` (the 16x16 slot expanded by 1 px on
/// every side).
pub fn hovered_slot(host: &dyn ClientHost, menu: MenuRef, mouse: [f32; 2]) -> Option<usize> {
    let boxes = menu.slot_boxes(host)?;
    boxes.into_iter().enumerate().find_map(|(i, rect)| {
        let [x, y, w, h] = rect?;
        (mouse[0] >= x - 1.0
            && mouse[0] < x + w + 1.0
            && mouse[1] >= y - 1.0
            && mouse[1] < y + h + 1.0)
            .then_some(i)
    })
}

fn glfw_mouse_key_name(button: i32) -> Option<String> {
    Some(match button {
        0 => "key.mouse.left".to_owned(),
        1 => "key.mouse.right".to_owned(),
        2 => "key.mouse.middle".to_owned(),
        n if n >= 3 => format!("key.mouse.{}", n + 1),
        _ => return None,
    })
}

#[mod_api::sunrise_mod]
impl mod_api::Hooks for InventoryMod {
    fn register(&self, registrar: &mut dyn Registrar, _context: &RegistrationContext) {
        if let Ok(mut st) = self.state.lock() {
            st.settings.register(registrar);
        }
    }

    fn client_setup(&self, host: &mut dyn ClientSetupContext, _event: &mut ClientSetupEvent) {
        if let Ok(mut st) = self.state.lock() {
            st.settings.setup(host);
        }
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPreEvent) {
        if let Ok(mut st) = self.state.lock() {
            st.settings.migrate_if_needed(host);
        }
    }

    fn screen_render_foreground(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenRenderForegroundEvent<'_>,
    ) {
        if event.screen.id != "inventory" {
            return;
        }
        let sort_on = self
            .state
            .lock()
            .ok()
            .is_some_and(|st| st.settings.sort(host));
        if !sort_on {
            return;
        }
        let Some(menu) = live_menu(host) else {
            return;
        };
        sorting::draw(host, event.draw, event.screen, menu);
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        if event.screen.id != "inventory" {
            return Flow::Continue;
        }
        let Some(menu) = live_menu(host) else {
            return Flow::Continue;
        };
        let (sort_on, sort_mouse_match, tweaks_on) = {
            let Ok(st) = self.state.lock() else {
                return Flow::Continue;
            };
            let sort_on = st.settings.sort(host);
            let sort_mouse_match = sort_on
                && !host.is_input_captured()
                && glfw_mouse_key_name(event.button)
                    .is_some_and(|name| st.settings.sort_key_matches(host, &name, event.modifiers));
            let tweaks_on = st.settings.mouse_tweaks(host);
            (sort_on, sort_mouse_match, tweaks_on)
        };
        if sort_on && event.button == 0 && sorting::handle_button_press(host, event.screen, menu) {
            return Flow::Cancel;
        }
        let slot = hovered_slot(host, menu, event.screen.mouse);
        if sort_mouse_match && sorting::handle_sort_key(host, event.screen, menu, slot) {
            return Flow::Cancel;
        }
        if !tweaks_on {
            return Flow::Continue;
        }
        let shift = (event.modifiers & 1) != 0;
        let cancel = self.state.lock().ok().is_some_and(|mut st| {
            st.tweaks
                .on_press(host, event.screen, menu, slot, event.button, shift)
        });
        if cancel { Flow::Cancel } else { Flow::Continue }
    }

    fn screen_mouse_dragged_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseDraggedPreEvent<'_>,
    ) -> Flow {
        if event.screen.id != "inventory" {
            return Flow::Continue;
        }
        let tweaks_on = self
            .state
            .lock()
            .ok()
            .is_some_and(|st| st.settings.mouse_tweaks(host));
        if !tweaks_on {
            return Flow::Continue;
        }
        let Some(menu) = live_menu(host) else {
            return Flow::Continue;
        };
        let slot = hovered_slot(host, menu, event.screen.mouse);
        let shift = (event.modifiers & 1) != 0;
        let cancel = self.state.lock().ok().is_some_and(|mut st| {
            st.tweaks
                .on_drag(host, event.screen, menu, slot, event.button, shift)
        });
        if cancel { Flow::Cancel } else { Flow::Continue }
    }

    fn screen_mouse_button_released_pre(
        &self,
        _host: &mut dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        let cancel = self
            .state
            .lock()
            .ok()
            .is_some_and(|mut st| st.tweaks.on_release(event.button));
        if cancel { Flow::Cancel } else { Flow::Continue }
    }

    fn screen_mouse_scrolled_post(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseScrolledPostEvent<'_>,
    ) {
        if event.screen.id != "inventory" || event.scroll[1] == 0.0 {
            return;
        }
        let active = self.state.lock().ok().is_some_and(|st| {
            st.settings.mouse_tweaks(host) && st.settings.mouse_tweaks_wheel(host)
        });
        if !active {
            return;
        }
        let Some(menu) = live_menu(host) else {
            return;
        };
        let slot = hovered_slot(host, menu, event.screen.mouse);
        if let Ok(mut st) = self.state.lock() {
            st.tweaks
                .on_scroll(host, event.screen, menu, slot, event.scroll[1]);
        }
    }

    fn screen_key_pressed_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenKeyPressedPreEvent<'_>,
    ) -> Flow {
        if event.screen.id != "inventory" || event.repeat || host.is_input_captured() {
            return Flow::Continue;
        }
        let matched = self.state.lock().ok().is_some_and(|st| {
            st.settings.sort(host)
                && st
                    .settings
                    .sort_key_matches(host, event.key, event.modifiers)
        });
        if !matched {
            return Flow::Continue;
        }
        let Some(menu) = live_menu(host) else {
            return Flow::Continue;
        };
        let slot = hovered_slot(host, menu, event.screen.mouse);
        if sorting::handle_sort_key(host, event.screen, menu, slot) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn screen_closing(&self, _host: &dyn ClientHost, _event: &mut ScreenClosingEvent<'_>) {
        if let Ok(mut st) = self.state.lock() {
            st.tweaks.reset();
        }
    }
}
