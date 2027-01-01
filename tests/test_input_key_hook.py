"""Run the actual window-key callback with fake normal/early-return handlers."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from tests.native_hook_sources import native_hook_sources

from tests.test_world_input_capture import method

ROOT = Path(__file__).resolve().parents[1]


class InputKeyHookTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("rustc"), "requires Rust")
    def test_panel_receives_named_nonrepeat_presses(self):
        source = native_hook_sources()
        actual = method(source.replace("    pub(super) fn native_panel_key_event(", "    fn native_panel_key_event("), "native_panel_key_event")
        fixture = r"""
type KeyCode = i32;
mod game { pub struct ClientTurn; }
use game::ClientTurn;
mod keybinds {
    pub fn key_name(key: i32) -> Option<&'static str> {
        (key == 1).then_some("key.keyboard.a")
    }
}
#[derive(Default)]
struct Game { calls: Vec<&'static str> }
impl Game {
    fn native_panel_key(&mut self, _lp: &mut ClientTurn, name: &'static str) { self.calls.push(name); }
    METHOD
}
#[test]
fn panel_receives_only_named_nonrepeat_presses() {
    let mut game = Game::default();
    let mut lp = ClientTurn;
    game.native_panel_key_event(&mut lp, 1, true, false);
    game.native_panel_key_event(&mut lp, 1, true, true);
    game.native_panel_key_event(&mut lp, 1, false, false);
    game.native_panel_key_event(&mut lp, 2, true, false);
    assert_eq!(game.calls, ["key.keyboard.a"]);
}
""".replace("METHOD", actual)
        target = ROOT / "target"
        target.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=target) as folder:
            src, exe = Path(folder) / "panel.rs", Path(folder) / "panel.exe"
            src.write_text(fixture, encoding="utf-8")
            subprocess.run(["rustc", "--edition=2024", "--test", str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)

    @unittest.skipUnless(shutil.which("rustc"), "requires Rust")
    def test_original_event_after_handling_and_source_gates(self):
        source = (ROOT / "crates/sunrise-client-gameplay/src/game/runtime/window_handler.rs").read_text(encoding="utf-8")
        actual = method(source, "window_event") + method(source, "window_event_in")
        fixture = r"""
type WindowId = i32;
mod game { pub struct ClientTurn; }
use game::ClientTurn;
struct ActiveEventLoop;
struct Window;
impl Window { fn id(&self) -> i32 { 7 } }
mod input_trace {
    #[derive(Clone, Copy)]
    pub enum InputOrigin { User, Agent, Game }
}
mod sunrise_client {
    pub mod keybinds {
        pub fn key_name(code: i32) -> Option<&'static str> { (code == 1).then_some("key.keyboard.a") }
        pub fn layout_key_name(_: super::super::PhysicalKey, layout: &&'static str) -> Option<&'static str> {
            (*layout == "z").then_some("key.keyboard.z")
        }
        pub fn raw_key_code(key: super::super::PhysicalKey) -> u32 {
            match key { super::super::PhysicalKey::Code(c) => c as u32, super::super::PhysicalKey::Unidentified(c) => 100 + c as u32 }
        }
    }
}
mod winit {
    pub mod event {
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub enum ElementState { Pressed, Released }
    }
    pub mod platform {
        pub mod modifier_supplement {
            pub trait KeyEventExtModifierSupplement { fn key_without_modifiers(&self) -> &'static str; }
            impl KeyEventExtModifierSupplement for super::super::super::KeyEvent {
                fn key_without_modifiers(&self) -> &'static str { self.text }
            }
        }
    }
}
mod mod_api {
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum KeyAction { Press, Release, Repeat }
}
use mod_api::KeyAction;
use winit::event::ElementState;
#[derive(Clone, Copy, Debug, PartialEq)]
enum PhysicalKey { Code(i32), Unidentified(i32) }
#[derive(Clone, Debug, PartialEq)]
struct KeyEvent { physical_key: PhysicalKey, text: &'static str, state: ElementState, repeat: bool }
enum WindowEvent { KeyboardInput { event: KeyEvent, is_synthetic: bool }, Other }
fn glfw_modifiers(bits: u32) -> u32 { bits }
// Starling's window_handler.rs reads the unmodified key through a function of its own (Android has no modifier
// supplement).
fn key_without_modifiers(event: &KeyEvent) -> &'static str { event.text }
struct ClientState { window: (Option<Window>,), modifiers: u32, unclaimed_window: bool }
struct ClientGame { client: ClientState, early: bool,
                    calls: Vec<&'static str>, observed: Vec<(&'static str, Option<&'static str>, u32, KeyAction, u32)> }
impl ClientGame {
    fn scripted_run(&self) -> bool { false }
    // `game/interface/pointer_capture.rs`: a mod screen's deferred pointer grab; no mod screen here.
    fn apply_pointer_grab_request(&mut self, _: &mut ClientTurn) {}
    fn with_here<R>(&mut self, f: impl FnOnce(&mut Self, &mut ClientTurn) -> R) -> R {
        f(self, &mut ClientTurn)
    }
    fn handle_window_event(&mut self, _: &mut ClientTurn, _: &ActiveEventLoop, _: WindowId, mut event: WindowEvent,
                           _: input_trace::InputOrigin) {
        self.calls.push("handle"); self.client.modifiers = 0;
        if let WindowEvent::KeyboardInput { event, .. } = &mut event { event.physical_key = PhysicalKey::Code(99); event.text = ""; }
        if self.early { return; }
        self.calls.push("finish");
    }
    fn key_input(&mut self, _: &mut ClientTurn, name: Option<&'static str>, layout: Option<&'static str>, raw: u32, action: KeyAction,
                 modifiers: u32) {
        let name = name.unwrap_or("key.keyboard.unknown");
        self.calls.push("hook"); self.observed.push((name, layout, raw, action, modifiers));
    }
    METHOD
}
#[test]
fn all_actions_consumption_and_window_gates() {
    for (state, repeat, action) in [(ElementState::Pressed, false, KeyAction::Press),
        (ElementState::Pressed, true, KeyAction::Repeat), (ElementState::Released, false, KeyAction::Release)] {
        // The handler blanks its copy's text; the hook still sees the original layout key.
        for (physical_key, name, raw) in [(PhysicalKey::Code(1), "key.keyboard.a", 1),
            (PhysicalKey::Code(2), "key.keyboard.unknown", 2), (PhysicalKey::Unidentified(3), "key.keyboard.unknown", 103)] {
            for early in [false, true] {
                let original = KeyEvent { physical_key: physical_key.clone(), text: "z", state, repeat };
                for (window, id, synthetic, fires) in [(true,7,false,true), (true,8,false,false),
                    (true,7,true,false), (false,7,false,false)] {
                    let mut game = ClientGame {
                        client: ClientState { window: (window.then_some(Window),), modifiers: 5, unclaimed_window: false },
                        early, calls: vec![], observed: vec![] };
                    game.window_event(&ActiveEventLoop, id, WindowEvent::KeyboardInput { event: original.clone(), is_synthetic: synthetic });
                    let mut expected = vec!["handle"];
                    if !early { expected.push("finish"); }
                    if fires { expected.push("hook"); }
                    assert_eq!(game.calls, expected);
                    assert_eq!(game.observed, if fires { vec![(name, Some("key.keyboard.z"), raw, action, 5)] } else { vec![] });
                }
            }
        }
    }
    let mut game = ClientGame {
        client: ClientState { window: (Some(Window),), modifiers: 5, unclaimed_window: false },
        early: false, calls: vec![], observed: vec![] };
    game.window_event(&ActiveEventLoop, 7, WindowEvent::Other);
    assert!(game.observed.is_empty());
    // Nor does a person's key at an agent's window no one has clicked yet.
    let mut game = ClientGame {
        client: ClientState { window: (Some(Window),), modifiers: 5, unclaimed_window: true },
        early: false, calls: vec![], observed: vec![] };
    let key = KeyEvent { physical_key: PhysicalKey::Code(1), text: "z", state: ElementState::Pressed, repeat: false };
    game.window_event(&ActiveEventLoop, 7, WindowEvent::KeyboardInput { event: key, is_synthetic: false });
    assert!(game.observed.is_empty());
}
""".replace("METHOD", actual)
        target = ROOT / "target"
        target.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=target) as folder:
            src, exe = Path(folder) / "key.rs", Path(folder) / "key.exe"
            src.write_text(fixture, encoding="utf-8")
            subprocess.run(["rustc", "--edition=2024", "--test", str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)
