//! Bedrock's touch inventory on the screens with slots, made of the clicks a mouse makes there (so
//! a server sees vanilla's): a tap picks a stack, framed, its tooltip beside the window; a tap on
//! another slot moves it there (onto the same item as much as fits, onto another item the two
//! swap); a finger held on a stack picks half of it, shown by a bar on the slot; a second quick
//! tap on the picked stack sends it to the other side (Shift-click); a tap outside the window
//! throws it. In creative an item of the tabs taps into a slot as a full stack, and a stack
//! tapped or let go on the Destroy Item slot is destroyed, on a tab's grid of items goes back to
//! the tab. With a stack picked (or a finger still on the half it held), a finger drawn across
//! slots shares it out among them, as the mouse's drag does (QUICK_CRAFT). Stacks slide to where
//! they went, and a finger on a slot's frame or just past it still means that slot. A finger
//! dragged across the player turns it round. A finger that moves from a slot (nothing picked)
//! scrolls or drags as the pointer does elsewhere.
use super::super::input_trace::InputOrigin;
use super::super::{Screen, event_loop::EventLoopCtl};
use std::time::{Duration, Instant};
use sunrise_client::{
    creative::Creative,
    hud::{HudBatch, rgba},
    items::ItemStack,
};
use winit::{
    dpi::PhysicalPosition,
    event::{DeviceId, ElementState, MouseButton, Touch, TouchPhase, WindowEvent},
    keyboard::KeyCode,
    window::WindowId,
};

/// How long a finger rests on a stack to pick half of it.
const HOLD: Duration = Duration::from_millis(450);
/// A second tap on the picked stack this soon sends it across.
const DOUBLE_TAP: Duration = Duration::from_millis(350);
/// How long a moved stack takes to slide to its slot.
const SLIDE: Duration = Duration::from_millis(150);
/// How far from a slot's middle a finger still means it: half its 18-pixel cell and 2 beyond.
const REACH: f32 = 11.0;
/// Degrees the player turns for each GUI pixel a finger drags across it.
const TURN: f32 = 2.5;

#[derive(Default)]
pub(super) struct SlotTouch {
    /// The finger on a slot (or outside the window with a stack picked), not yet lifted or moved.
    down: Option<Down>,
    picked: Option<Picked>,
    /// Stacks sliding to the slots they went to.
    slides: Vec<Slide>,
    /// The finger turning the player, and where it was last (window pixels).
    turning: Option<(u64, f64)>,
    /// The finger drawing the pick across slots.
    spread: Option<Spread>,
    /// How far the player was turned, in degrees.
    spin: f32,
}

struct Slide {
    /// What the slot it goes to holds once it lands.
    stack: ItemStack,
    from: usize,
    to: usize,
    at: Instant,
}

/// A finger drawn across slots with a stack picked: the slots it crossed, in order, which share
/// the stack out once it lifts.
struct Spread {
    finger: u64,
    slots: Vec<usize>,
}

struct Down {
    /// Where it landed, to hand it to the pointer if it moves.
    touch: Touch,
    /// None: outside the window.
    slot: Option<usize>,
    at: Instant,
    /// The hold already picked half of the stack.
    held: bool,
}

#[derive(Clone, Copy)]
struct Picked {
    slot: usize,
    half: bool,
    at: Instant,
}

impl crate::game::ClientGame<'_> {
    /// The screens whose slots the fingers work as Bedrock's.
    fn slot_touch_screen(&self, lp: &crate::game::ClientTurn) -> bool {
        matches!(self.client.screen, Screen::Inventory | Screen::Creative)
            && self.client.title.0.is_none()
            && lp.common.pl.carried.is_none()
            && self.has_touch()
    }

    fn touch_gui_batch(&self) -> HudBatch {
        self.interface_batch(self.touch_size())
    }

    /// The slot under a window position, and whether it is outside the window.
    fn slot_touch_at(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: PhysicalPosition<f64>,
    ) -> (Option<usize>, bool) {
        let batch = self.touch_gui_batch();
        let gui = self.interface_point([p.x as f32, p.y as f32], batch.scale);
        if self.client.touch.slots.spread.is_none() {
            self.bedrock_side(lp, gui.0, batch.width);
        }
        let slot = self
            .slot_at(lp, &batch, gui.0, gui.1)
            .or_else(|| self.touch_slot_near(lp, &batch, gui));
        let cursor = std::mem::replace(&mut self.client.cursor, gui);
        let outside = slot.is_none() && self.clicked_outside(lp, &batch);
        self.client.cursor = cursor;
        (slot, outside)
    }

    /// Whether a window position is on the player shown in the inventory (its box in the survival
    /// inventory, in the creative screen's inventory tab).
    fn touch_on_player(&self, lp: &crate::game::ClientTurn, p: PhysicalPosition<f64>) -> bool {
        let batch = self.touch_gui_batch();
        let (x, y) = self.interface_point([p.x as f32, p.y as f32], batch.scale);
        let (ox, oy) = self.inventory_origin(lp, &batch);
        let [x0, y0, x1, y1] = if self.creative_inventory_open() {
            [73.0, 6.0, 105.0, 49.0]
        } else if self.client.screen == Screen::Inventory
            && lp.common.pl.container.is_none()
            && lp.common.pl.station.is_none()
            && lp.common.pl.craft_size != 3
            && !self.mount_active()
        {
            [26.0, 8.0, 75.0, 78.0]
        } else {
            return false;
        };
        (ox + x0..ox + x1).contains(&x) && (oy + y0..oy + y1).contains(&y)
    }

    /// How far a finger turned the inventory's player, in degrees, while using direct touch.
    /// Virtual Mouse uses the same cursor-following preview as a physical mouse.
    pub(in crate::game) fn player_spin(&self) -> Option<f32> {
        #[cfg(target_os = "android")]
        if self.client.mobile.ui.virtual_mouse {
            return None;
        }
        self.has_touch().then_some(self.client.touch.slots.spin)
    }

    /// The slot whose cell holds `gui` (its frame, a little past it), the nearest if two do.
    fn touch_slot_near(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
        gui: (f32, f32),
    ) -> Option<usize> {
        let (ox, oy) = self.inventory_origin(lp, batch);
        self.slots(lp)
            .into_iter()
            .map(|i| {
                let (sx, sy) = self.slot_position(lp, i);
                (i, ox + sx + 8.0 - gui.0, oy + sy + 8.0 - gui.1)
            })
            .filter(|&(_, dx, dy)| dx.abs() <= REACH && dy.abs() <= REACH)
            .min_by(|a, b| (a.1 * a.1 + a.2 * a.2).total_cmp(&(b.1 * b.1 + b.2 * b.2)))
            .map(|(i, ..)| i)
    }

    fn touch_has_stack(&mut self, lp: &mut crate::game::ClientTurn, slot: usize) -> bool {
        self.touch_stack(lp, slot).is_some()
    }

    /// The stack a slot shows: a creative tab's display slots show the tab's list.
    fn touch_stack(&mut self, lp: &mut crate::game::ClientTurn, slot: usize) -> Option<ItemStack> {
        self.bedrock_for_slot(lp, slot);
        if !self.touch_display_slot(slot) {
            return self.slot_view(lp, slot);
        }
        let first = self.client.creative_screen.0.first_row(&self.pack.names);
        let items = self.client.creative_screen.0.items(&self.pack.names);
        items.get(first * 9 + slot - Creative::DISPLAY).cloned()
    }

    /// A finger on a screen with slots: true when it is the touch inventory's (the pointer then
    /// leaves it alone).
    pub(in crate::game) fn slot_touch_event(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        t: &Touch,
    ) -> bool {
        // A slot drag can hand its finger to the list pointer; that pointer
        // retains ownership through the matching release.
        if self.client.touch.pointer.owns(t.id) {
            let layout = self.touch_layout();
            let slop = sunrise_client::touch::slop(layout.width, layout.height);
            for event in self.client.touch.pointer.event(t, slop, Instant::now()) {
                self.handle_window_event(lp, event_loop, id, event, InputOrigin::User);
            }
            return true;
        }
        if !self.slot_touch_screen(lp) {
            self.client.touch.slots = SlotTouch::default();
            return false;
        }
        if let Some((finger, last)) = self.client.touch.slots.turning
            && finger == t.id
        {
            let scale = f64::from(self.touch_gui_batch().scale);
            // A rightward drag lowers the yaw (`mob_preview` adds the spin to the body's yaw), so
            // the model's front follows the finger, as the cursor turns it on desktop.
            self.client.touch.slots.spin -= ((t.location.x - last) / scale) as f32 * TURN;
            self.client.touch.slots.turning = match t.phase {
                TouchPhase::Ended | TouchPhase::Cancelled => None,
                _ => Some((finger, t.location.x)),
            };
            return true;
        }
        match t.phase {
            TouchPhase::Started => {
                if self.client.touch.slots.down.is_some()
                    || self.client.touch.slots.turning.is_some()
                    || self.client.touch.slots.spread.is_some()
                {
                    return true;
                }
                let batch = self.touch_gui_batch();
                let (x, _) =
                    self.interface_point([t.location.x as f32, t.location.y as f32], batch.scale);
                self.bedrock_side(lp, x, batch.width);
                if self.touch_on_player(lp, t.location) {
                    self.client.touch.slots.turning = Some((t.id, t.location.x));
                    return true;
                }
                let (slot, outside) = self.slot_touch_at(lp, t.location);
                let picked = self.client.touch.slots.picked.is_some();
                // With a stack picked, the creative screen's Destroy Item slot and a tab's grid
                // of items off its cells take a tap as outside the window does.
                let target = slot.is_some()
                    || (picked && (outside || self.touch_drop_at(lp, t.location).is_some()));
                if !target {
                    // A button, a tab, the recipe book: the pointer's, and the pick is dropped.
                    if picked {
                        self.touch_unpick(lp, event_loop, id, t.device_id);
                    }
                    return false;
                }
                self.client.touch.slots.down = Some(Down {
                    touch: *t,
                    slot,
                    at: Instant::now(),
                    held: false,
                });
                true
            }
            TouchPhase::Moved => {
                if let Some(spread) = &self.client.touch.slots.spread {
                    if spread.finger == t.id {
                        self.touch_spread_over(lp, t.location);
                    }
                    return true;
                }
                let Some(down) = &self.client.touch.slots.down else {
                    return false;
                };
                if down.touch.id != t.id {
                    return true;
                }
                let layout = self.touch_layout();
                let slop = sunrise_client::touch::slop(layout.width, layout.height);
                let (dx, dy) = (
                    t.location.x - down.touch.location.x,
                    t.location.y - down.touch.location.y,
                );
                if (dx * dx + dy * dy).sqrt() < f64::from(slop) {
                    return true;
                }
                // From a slot with a stack picked (or the half the finger held): drawn across
                // slots, which share it out. A tab's items still scroll under a finger.
                if self.client.touch.slots.picked.is_some()
                    && let Some(slot) = down.slot
                    && !self.touch_display_slot(slot)
                {
                    let finger = down.touch.id;
                    self.client.touch.slots.down = None;
                    self.client.touch.slots.spread = Some(Spread {
                        finger,
                        slots: Vec::new(),
                    });
                    self.touch_spread_add(slot);
                    self.touch_spread_over(lp, t.location);
                    return true;
                }
                if down.held {
                    return true;
                }
                // It moves: the pointer's from where it landed (a list scrolls, a scrollbar
                // drags).
                let start = self.client.touch.slots.down.take().expect("down").touch;
                let gui_scale = self.touch_gui_batch().scale;
                self.client.touch.pointer.set_gui_scale(
                    gui_scale,
                    self.client.settings.mouse_wheel_sensitivity as f32,
                );
                let now = Instant::now();
                let mut events = self.client.touch.pointer.event(&start, slop, now);
                events.extend(self.client.touch.pointer.event(t, slop, now));
                for mouse in events {
                    self.handle_window_event(lp, event_loop, id, mouse, InputOrigin::User);
                }
                true
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if let Some(spread) = self.client.touch.slots.spread.take_if(|s| s.finger == t.id) {
                    if t.phase == TouchPhase::Ended {
                        self.touch_spread_end(
                            lp,
                            event_loop,
                            id,
                            t.device_id,
                            spread.slots,
                            t.location,
                        );
                    }
                    return true;
                }
                let Some(down) = self.client.touch.slots.down.take_if(|d| d.touch.id == t.id)
                else {
                    return self.client.touch.slots.down.is_some();
                };
                if t.phase == TouchPhase::Ended && !down.held {
                    // Off the slots the tap is where the finger landed, the place it was judged.
                    let at = match down.slot {
                        Some(_) => t.location,
                        None => down.touch.location,
                    };
                    self.touch_slot_tap(lp, event_loop, id, t.device_id, down.slot, at);
                }
                true
            }
        }
    }

    /// Once a frame: a finger resting on a stack picks half of it.
    pub(in crate::game) fn slot_touch_frame(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
    ) {
        if !self.slot_touch_screen(lp) {
            self.client.touch.slots = SlotTouch::default();
            return;
        }
        let Some(down) = &self.client.touch.slots.down else {
            return;
        };
        let (Some(slot), false, device) = (down.slot, down.held, down.touch.device_id) else {
            return;
        };
        if down.at.elapsed() < HOLD
            || self.touch_display_slot(slot)
            || !self.touch_has_stack(lp, slot)
        {
            return;
        }
        if let Some(down) = &mut self.client.touch.slots.down {
            down.held = true;
        }
        self.touch_pick(lp, event_loop, id, device, slot, true);
        self.touch_vibrate(super::SPLIT_BUZZ);
    }

    /// A tap at `at`: on a slot (`Some`), or outside the window, on the Destroy Item slot or on a
    /// tab's grid of items off its cells.
    fn touch_slot_tap(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        device: DeviceId,
        slot: Option<usize>,
        at: PhysicalPosition<f64>,
    ) {
        let picked = self.client.touch.slots.picked;
        match (picked, slot) {
            (None, Some(slot)) => {
                if self.touch_has_stack(lp, slot) {
                    self.touch_pick(lp, event_loop, id, device, slot, false);
                }
            }
            (None, None) => {}
            (Some(p), None) => {
                // A mouse carrying it clicks there: out of the window it is thrown, on the
                // Destroy Item slot it is destroyed, on a tab's grid of items it goes back to the
                // tab. What the hand still holds goes back where the pick was.
                let at = self.touch_drop_at(lp, at).unwrap_or(at);
                self.touch_grab(lp, event_loop, id, device, p);
                self.touch_click_at(lp, event_loop, id, device, at, MouseButton::Left, false);
                self.touch_put_back(lp, event_loop, id, device, p);
                self.touch_unpick(lp, event_loop, id, device);
            }
            (Some(p), Some(slot)) if slot == p.slot => {
                if !p.half && p.at.elapsed() < DOUBLE_TAP && !self.touch_display_slot(slot) {
                    let before = self.touch_contents(lp);
                    self.touch_slot_click(
                        lp,
                        event_loop,
                        id,
                        device,
                        slot,
                        MouseButton::Left,
                        true,
                    );
                    self.touch_slide(lp, &before, p.slot);
                }
                self.touch_unpick(lp, event_loop, id, device);
            }
            (Some(p), Some(slot)) => {
                let before = self.touch_contents(lp);
                self.touch_grab(lp, event_loop, id, device, p);
                self.touch_slot_click(lp, event_loop, id, device, slot, MouseButton::Left, false);
                // What the hand still holds goes back where the pick was: a swapped stack, what did
                // not fit (onto a creative tab, which takes it away).
                if lp.common.pl.carried.is_some() {
                    self.touch_slot_click(
                        lp,
                        event_loop,
                        id,
                        device,
                        p.slot,
                        MouseButton::Left,
                        false,
                    );
                }
                self.touch_slide(lp, &before, p.slot);
                self.touch_unpick(lp, event_loop, id, device);
            }
        }
    }

    /// The slot under a finger drawing the pick across slots joins them.
    fn touch_spread_over(&mut self, lp: &mut crate::game::ClientTurn, at: PhysicalPosition<f64>) {
        if let (Some(slot), _) = self.slot_touch_at(lp, at) {
            self.touch_spread_add(slot);
        }
    }

    /// Slot `slot` joins the slots the pick is shared out among: not the pick's own, a tab's
    /// display slot or a crafting result (200).
    fn touch_spread_add(&mut self, slot: usize) {
        let Some(p) = self.client.touch.slots.picked else {
            return;
        };
        if slot == p.slot || slot == 200 || self.touch_display_slot(slot) {
            return;
        }
        if let Some(spread) = &mut self.client.touch.slots.spread
            && !spread.slots.contains(&slot)
        {
            spread.slots.push(slot);
        }
    }

    /// The finger drawn across `slots` lifted at `at`: the pick shared out among them, as the
    /// mouse's drag does it (pressed on the first, moved over the rest, let go), what the hand
    /// keeps going back where the pick was. Across one slot it is a tap there.
    fn touch_spread_end(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        device: DeviceId,
        slots: Vec<usize>,
        at: PhysicalPosition<f64>,
    ) {
        let Some(p) = self.client.touch.slots.picked else {
            return;
        };
        // Let go over the Destroy Item slot or a tab's grid of items, the pick goes there,
        // whatever slots the finger crossed on its way.
        if self.touch_drop_at(lp, at).is_some() {
            self.touch_slot_tap(lp, event_loop, id, device, None, at);
            return;
        }
        match slots[..] {
            [] => {}
            [slot] => self.touch_slot_tap(lp, event_loop, id, device, Some(slot), at),
            _ => {
                let before = self.touch_contents(lp);
                self.touch_grab(lp, event_loop, id, device, p);
                for (i, &slot) in slots.iter().enumerate() {
                    let position = self.touch_slot_center(lp, slot);
                    self.handle_window_event(
                        lp,
                        event_loop,
                        id,
                        WindowEvent::CursorMoved {
                            device_id: device,
                            position,
                        },
                        InputOrigin::User,
                    );
                    if i == 0 {
                        self.touch_mouse_button(lp, event_loop, id, device, ElementState::Pressed);
                    }
                }
                self.touch_mouse_button(lp, event_loop, id, device, ElementState::Released);
                self.touch_put_back(lp, event_loop, id, device, p);
                self.touch_slide(lp, &before, p.slot);
                self.touch_unpick(lp, event_loop, id, device);
            }
        }
    }

    /// What the hand still holds after the pick was used goes back where the pick was; what is
    /// left of a tab's item goes, as the creative screen's cursor does.
    fn touch_put_back(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        device: DeviceId,
        p: Picked,
    ) {
        if lp.common.pl.carried.is_none() {
            return;
        }
        if self.touch_display_slot(p.slot) {
            lp.common.pl.carried = None;
        } else {
            self.touch_slot_click(lp, event_loop, id, device, p.slot, MouseButton::Left, false);
        }
    }

    /// Where a pick let go of at window position `p` is clicked with in hand when `p` is on no
    /// slot: the creative screen's Destroy Item slot (its middle, as a finger means a slot a
    /// little past its frame), or `p` on a tab's grid of items off its cells.
    fn touch_drop_at(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: PhysicalPosition<f64>,
    ) -> Option<PhysicalPosition<f64>> {
        if self.client.screen != Screen::Creative {
            return None;
        }
        let batch = self.touch_gui_batch();
        let gui = self.interface_point([p.x as f32, p.y as f32], batch.scale);
        self.bedrock_side(lp, gui.0, batch.width);
        let (ox, oy) = Self::creative_origin(&batch);
        if self.creative_inventory_open() && Creative::near_trash((gui.0 - ox, gui.1 - oy), REACH) {
            let (x, y) = Creative::TRASH_POSITION;
            return Some(self.interface_window_point((ox + x + 8.0, oy + y + 8.0), batch.scale));
        }
        self.creative_catalog_at(&batch, gui).then_some(p)
    }

    fn touch_mouse_button(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        device: DeviceId,
        state: ElementState,
    ) {
        self.handle_window_event(
            lp,
            event_loop,
            id,
            WindowEvent::MouseInput {
                device_id: device,
                state,
                button: MouseButton::Left,
            },
            InputOrigin::User,
        );
    }

    /// What every slot holds now (a creative tab's display slots aside: they never change).
    fn touch_contents(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Vec<(usize, Option<ItemStack>)> {
        // Bedrock Inventory: its inventory's window has them all, whichever is worked with.
        self.bedrock_for_slot(lp, 0);
        let slots: Vec<usize> = self
            .slots(lp)
            .into_iter()
            .filter(|&s| !self.touch_display_slot(s))
            .collect();
        slots
            .into_iter()
            .map(|s| (s, self.slot_view(lp, s)))
            .collect()
    }

    /// Each slot that gained a stack since `before` gets it sliding in from the slot that lost
    /// it (else from `from`, the picked slot: a creative tab's).
    fn touch_slide(
        &mut self,
        lp: &crate::game::ClientTurn,
        before: &[(usize, Option<ItemStack>)],
        from: usize,
    ) {
        let same = |a: &ItemStack, b: &ItemStack| a.item == b.item && a.extra == b.extra;
        let (mut lost, mut gained) = (Vec::new(), Vec::new());
        for (slot, old) in before {
            let new = self.slot_view(lp, *slot);
            match (old, new) {
                (old, new) if *old == new => {}
                (Some(o), Some(n)) if same(o, &n) => {
                    if n.count > o.count {
                        gained.push((*slot, n));
                    } else {
                        lost.push((*slot, o.clone()));
                    }
                }
                (old, new) => {
                    lost.extend(old.clone().map(|o| (*slot, o)));
                    gained.extend(new.map(|n| (*slot, n)));
                }
            }
        }
        let at = Instant::now();
        for (to, stack) in gained {
            let source = lost.iter().find(|(_, s)| same(s, &stack)).map(|(s, _)| *s);
            self.client.touch.slots.slides.push(Slide {
                stack,
                from: source.unwrap_or(from),
                to,
                at,
            });
        }
    }

    /// Takes the picked stack into the hand: all of it, half of it (the right button), or a full
    /// stack of a creative tab's item (Shift-click on it).
    fn touch_grab(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        device: DeviceId,
        p: Picked,
    ) {
        if self.touch_display_slot(p.slot) {
            self.touch_slot_click(lp, event_loop, id, device, p.slot, MouseButton::Left, true);
        } else {
            let button = if p.half {
                MouseButton::Right
            } else {
                MouseButton::Left
            };
            self.touch_slot_click(lp, event_loop, id, device, p.slot, button, false);
        }
    }

    /// Picks a stack (drawn by `draw_slot_pick`).
    fn touch_pick(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        device: DeviceId,
        slot: usize,
        half: bool,
    ) {
        self.client.touch.slots.picked = Some(Picked {
            slot,
            half,
            at: Instant::now(),
        });
        self.touch_unhover(lp, event_loop, id, device);
    }

    /// Lets go of the pick.
    fn touch_unpick(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        device: DeviceId,
    ) {
        self.client.touch.slots.picked = None;
        self.touch_unhover(lp, event_loop, id, device);
    }

    /// The cursor out of the window: no slot shows hovered, no tooltip follows the finger.
    fn touch_unhover(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        device: DeviceId,
    ) {
        let away = PhysicalPosition::new(-1000.0, -1000.0);
        self.handle_window_event(
            lp,
            event_loop,
            id,
            WindowEvent::CursorMoved {
                device_id: device,
                position: away,
            },
            InputOrigin::User,
        );
    }

    /// The middle of a slot, in window pixels.
    fn touch_slot_center(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: usize,
    ) -> PhysicalPosition<f64> {
        self.bedrock_for_slot(lp, slot);
        let batch = self.touch_gui_batch();
        let (ox, oy) = self.inventory_origin(lp, &batch);
        let (sx, sy) = self.slot_position(lp, slot);
        self.interface_window_point((ox + sx + 8.0, oy + sy + 8.0), batch.scale)
    }

    /// Where `slot` is on the screen (GUI pixels), in whichever window shows it.
    fn touch_slot_gui(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: usize,
        batch: &HudBatch,
    ) -> (f32, f32) {
        self.bedrock_for_slot(lp, slot);
        let (ox, oy) = self.inventory_origin(lp, batch);
        let (sx, sy) = self.slot_position(lp, slot);
        (ox + sx, oy + sy)
    }

    fn touch_display_slot(&self, slot: usize) -> bool {
        self.client.screen == Screen::Creative
            && (Creative::DISPLAY..Creative::DISPLAY + 54).contains(&slot)
    }

    fn touch_slot_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        device: DeviceId,
        slot: usize,
        button: MouseButton,
        shift: bool,
    ) {
        let at = self.touch_slot_center(lp, slot);
        self.touch_click_at(lp, event_loop, id, device, at, button, shift);
    }

    /// A mouse click at a window position, Shift held for it when asked.
    fn touch_click_at(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        device: DeviceId,
        at: PhysicalPosition<f64>,
        button: MouseButton,
        shift: bool,
    ) {
        let held = shift.then(|| {
            sunrise_client_input::modifiers::hold(
                &mut self.client.modifiers,
                &mut self.client.physical_keys,
                KeyCode::ShiftLeft,
            )
        });
        self.handle_window_event(
            lp,
            event_loop,
            id,
            WindowEvent::CursorMoved {
                device_id: device,
                position: at,
            },
            InputOrigin::User,
        );
        for state in [ElementState::Pressed, ElementState::Released] {
            self.handle_window_event(
                lp,
                event_loop,
                id,
                WindowEvent::MouseInput {
                    device_id: device,
                    state,
                    button,
                },
                InputOrigin::User,
            );
        }
        if let Some(held) = held {
            sunrise_client_input::modifiers::restore(
                &mut self.client.modifiers,
                &mut self.client.physical_keys,
                held,
            );
        }
    }

    /// The touch inventory over the screen: stacks sliding to their slots, and the pick.
    pub(in crate::game) fn draw_slot_touch(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        if !self.slot_touch_screen(lp) {
            return;
        }
        self.draw_slides(lp, batch);
        self.draw_slot_pick(lp, batch);
        self.draw_spread(lp, batch);
    }

    /// The slots a finger drew the pick across, framed, each with what it would get: the stack
    /// shared out evenly (AbstractContainerMenu.getQuickCraftPlaceCount).
    fn draw_spread(&mut self, lp: &mut crate::game::ClientTurn, batch: &mut HudBatch) {
        let (Some(p), Some(spread)) = (
            self.client.touch.slots.picked,
            &self.client.touch.slots.spread,
        ) else {
            return;
        };
        let slots = spread.slots.clone();
        let Some(stack) = self.touch_stack(lp, p.slot) else {
            return;
        };
        let max = self
            .res
            .items()
            .get(&stack.item)
            .map_or(64, |i| i.max_stack)
            .max(1);
        let count = if self.touch_display_slot(p.slot) {
            max
        } else if p.half {
            stack.count.div_ceil(2)
        } else {
            stack.count
        };
        let share = count / slots.len().max(1) as u32;
        let white = rgba(255, 255, 255, 255);
        for slot in slots {
            let there = self.slot_view(lp, slot);
            if there
                .as_ref()
                .is_some_and(|s| s.item != stack.item || s.extra != stack.extra)
            {
                continue;
            }
            let (x, y) = self.touch_slot_gui(lp, slot, batch);
            let atlas = &self.client.gui.atlas;
            batch.fill(atlas, x - 1.0, y - 1.0, 18.0, 1.0, white);
            batch.fill(atlas, x - 1.0, y + 16.0, 18.0, 1.0, white);
            batch.fill(atlas, x - 1.0, y, 1.0, 16.0, white);
            batch.fill(atlas, x + 16.0, y, 1.0, 16.0, white);
            if share > 0 {
                let mut shown = stack.clone();
                shown.count = (there.map_or(0, |s| s.count) + share).min(max);
                self.draw_slot_item(lp, batch, None, usize::MAX, &Some(shown), x, y);
            }
        }
    }

    /// A moved stack slides from where it was (eased out), its slot showing it once it lands.
    fn draw_slides(&mut self, lp: &mut crate::game::ClientTurn, batch: &mut HudBatch) {
        let slides = std::mem::take(&mut self.client.touch.slots.slides);
        let mut kept = Vec::new();
        for slide in slides {
            let t = slide.at.elapsed().as_secs_f32() / SLIDE.as_secs_f32();
            if t >= 1.0 {
                continue;
            }
            let eased = 1.0 - (1.0 - t).powi(3);
            let (fx, fy) = self.touch_slot_gui(lp, slide.from, batch);
            let (tx, ty) = self.touch_slot_gui(lp, slide.to, batch);
            // The slot's own drawing waits under its background colour.
            let slot_grey = rgba(139, 139, 139, 255);
            batch.fill(&self.client.gui.atlas, tx, ty, 16.0, 16.0, slot_grey);
            let (x, y) = (fx + (tx - fx) * eased, fy + (ty - fy) * eased);
            self.draw_slot_item(
                lp,
                batch,
                None,
                usize::MAX,
                &Some(slide.stack.clone()),
                x,
                y,
            );
            kept.push(slide);
        }
        self.client.touch.slots.slides = kept;
    }

    /// The pick as Bedrock shows it: the slot framed, a bar over it for half of the stack, and its
    /// tooltip beside the window at the slot's height, near the pick and over no slot (under the
    /// window where the screen is too narrow for that).
    fn draw_slot_pick(&mut self, lp: &mut crate::game::ClientTurn, batch: &mut HudBatch) {
        let Some(p) = self.client.touch.slots.picked else {
            return;
        };
        let Some(stack) = self.touch_stack(lp, p.slot) else {
            return;
        };
        let (x, y) = self.touch_slot_gui(lp, p.slot, batch);
        let white = rgba(255, 255, 255, 255);
        let atlas = &self.client.gui.atlas;
        batch.fill(atlas, x - 1.0, y - 1.0, 18.0, 1.0, white);
        batch.fill(atlas, x - 1.0, y + 16.0, 18.0, 1.0, white);
        batch.fill(atlas, x - 1.0, y, 1.0, 16.0, white);
        batch.fill(atlas, x + 16.0, y, 1.0, 16.0, white);
        batch.fill(atlas, x, y, 16.0, 16.0, rgba(255, 255, 255, 60));
        if p.half {
            batch.fill(atlas, x + 1.0, y + 1.0, 14.0, 2.0, rgba(60, 60, 60, 255));
            batch.fill(atlas, x + 1.0, y + 1.0, 7.0, 2.0, rgba(85, 255, 85, 255));
        }
        let window = self.window_image(lp, batch);
        // Bedrock Inventory's two windows count as one: no slot of either under the tooltip.
        let (left, right) = if self.client.screen == Screen::Creative {
            Self::creative_bounds(batch)
        } else {
            (window.left as f32, (window.left + window.width) as f32)
        };
        // Clear of the window's frame and of the tooltip's own, on the roomier side; lines too
        // long for it wrap (a phone's GUI is narrow).
        const GAP: f32 = 8.0;
        let (room_right, room_left) = (batch.width - right - GAP - 4.0, left - GAP - 4.0);
        let room = room_right.max(room_left);
        let lines = self.wrap_tooltip(self.stack_tooltip(lp, &stack), room);
        let width = lines
            .iter()
            .map(|(t, _)| self.client.gui.atlas.font.width_text(t))
            .fold(0.0, f32::max);
        let (tx, ty) = if width <= room_right {
            (right + GAP, y + 4.0)
        } else if width <= room_left {
            (left - GAP - width, y + 4.0)
        } else {
            let bottom = (window.top + window.height) as f32;
            ((x + 8.0 - width / 2.0).max(4.0), bottom + GAP)
        };
        // draw_tooltip puts the box 12 right of and 12 above the point it is given.
        self.draw_tooltip_lines(lp, batch, &lines, tx - 12.0, ty + 12.0);
    }

    /// Tooltip lines wrapped to `width` GUI pixels (left whole when that is too narrow to read).
    fn wrap_tooltip(
        &self,
        lines: Vec<(sunrise_client::text::Text, u32)>,
        width: f32,
    ) -> Vec<(sunrise_client::text::Text, u32)> {
        if width < 60.0 {
            return lines;
        }
        let font = &self.client.gui.atlas.font;
        lines
            .into_iter()
            .flat_map(|(text, colour)| {
                font.split(&text, width)
                    .into_iter()
                    .map(move |part| (part, colour))
            })
            .collect()
    }
}
