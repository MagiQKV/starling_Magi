"""Exercise the screen stack helper without a game window."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from tests.rust_items import rust_fn


class NativeItemStackTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("rustc"), "requires Rust")
    def test_stack_and_decorations_are_forwarded_and_scaled(self):
        actual = rust_fn("native_item_stack_registered", owner="sunrise-client-gameplay")
        fixture = r"""
mod game { pub struct ClientTurn; }
use game::ClientTurn;
struct ItemStack { item: String, count: u32, damage: u32 }
struct HudBatch { vertices: Vec<u32>, scaled: Option<(usize, f32, f32, f32, f32)> }
impl HudBatch {
    fn scale_since(&mut self, start: usize, x: f32, y: f32, sx: f32, sy: f32) {
        self.scaled = Some((start, x, y, sx, sy));
    }
}
struct ClientGame;
impl ClientGame {
    fn draw_item_model(&self, _lp: &ClientTurn, batch: &mut HudBatch, stack: &ItemStack, x: f32, y: f32, _seed: i32) {
        assert_eq!((stack.count, stack.damage, x, y), (42, 13, 2.0, 3.0));
        batch.vertices.push(1);
    }
    fn draw_item_decorations(&self, _lp: &ClientTurn, batch: &mut HudBatch, stack: &ItemStack,
                             x: f32, y: f32, count: Option<&str>) {
        assert_eq!((stack.count, stack.damage, x, y, count), (42, 13, 2.0, 3.0, Some("")));
        batch.vertices.push(2);
    }
    METHOD
}
#[test]
fn stack_and_empty_item() {
    let game = ClientGame;
    let lp = ClientTurn;
    let mut batch = HudBatch { vertices: vec![0], scaled: None };
    let mut stack = ItemStack { item: "minecraft:air".into(), count: 42, damage: 13 };
    assert!(!game.native_item_stack_registered(&lp, &mut batch, &stack, [2.0, 3.0], 32.0));
    assert_eq!(batch.vertices, vec![0]);
    assert_eq!(batch.scaled, None);
    stack.item = "known".into();
    stack.count = 0;
    assert!(!game.native_item_stack_registered(&lp, &mut batch, &stack, [2.0, 3.0], 32.0));
    assert_eq!(batch.vertices, vec![0]);
    stack.count = 42;
    assert!(game.native_item_stack_registered(&lp, &mut batch, &stack, [2.0, 3.0], 16.0));
    assert_eq!(batch.vertices, vec![0, 1, 2]);
    assert_eq!(batch.scaled, None);
    assert!(game.native_item_stack_registered(&lp, &mut batch, &stack, [2.0, 3.0], 32.0));
    assert_eq!(batch.vertices, vec![0, 1, 2, 1, 2]);
    assert_eq!(batch.scaled, Some((3, 2.0, 3.0, 2.0, 2.0)));
}
""".replace("METHOD", actual)
        with tempfile.TemporaryDirectory() as folder:
            src, exe = Path(folder) / "item.rs", Path(folder) / "item.exe"
            src.write_text(fixture, encoding="utf-8")
            subprocess.run(["rustc", "--edition=2024", "--test", str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)
