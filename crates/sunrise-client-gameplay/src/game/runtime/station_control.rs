//! Control-socket commands for menus and item components, so scripts can
//! drive the workstation screens (`sunrise-ctl click-slot 600`, ...).
use super::Screen;
use serde_json::{Value, json};
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::integrated_link::NO_ANSWER;
use sunrise_gameplay_common::game::owner_link::{ControlRequest, OwnerRequest};
use sunrise_items::items::ItemStack;

pub(in crate::game) const HELP: &[&str] = &[
    "xp LEVELS                      add (or remove) experience levels",
    "setblock X Y Z BLOCK           place a block's default state (with its block entity)",
    "use X Y Z                      open the block's menu as if right-clicked",
    "click-slot ID [right] [shift]  click a menu slot (0-35 inventory, 300+ container, 600+ station, 650 result)",
    "click-gui X Y [right] [shift]  click at GUI pixel X Y relative to the menu's top-left corner",
    "book [next|back|take|sign|done] the open book or lectern: its page, or press one of its buttons",
    "type TEXT | type-back          type into the anvil name box / delete one character",
    "enchant ID LEVEL               enchant the held item (books store the enchantment)",
    "potion ITEM POTION             give a potion item (potion, splash_potion, lingering_potion, tipped_arrow)",
    "menu                           JSON dump of the open menu, carried stack and inventory",
    "effect ID SECONDS [AMPLIFIER]  give a status effect (effect clear removes all)",
    "effects                        list active status effects",
    "trade PROFESSION [LEVEL] [TYPE] open a villager trading menu (offers from the world's trade sequences)",
    "mount-menu [tame] [chest]      open the inventory of the nearest horse, donkey or mule (tame, chest set those)",
    "close                          close the open menu",
];
fn id(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}
fn stack_json(s: &ItemStack) -> Value {
    json!({
        "item": &*s.item,
        "count": s.count,
        "damage": s.damage,
        "enchantments": s.enchantments().iter().map(|(e, l)| json!([&**e, l])).collect::<Vec<_>>(),
        "stored_enchantments": s.stored_enchantments().iter().map(|(e, l)| json!([&**e, l])).collect::<Vec<_>>(),
        "repair_cost": s.repair_cost(),
        "custom_name": s.custom_name(),
        "potion": s.potion(),
        "trim": s.data().and_then(|d| d.trim.as_ref()).and_then(sunrise_items::item_data::trim::named).map(|(m, p)| json!([m, p])),
    })
}

impl crate::game::ClientGame<'_> {
    fn click_at(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        x: f32,
        y: f32,
        right: bool,
        shift: bool,
    ) {
        use winit::keyboard::KeyCode;
        let saved = self.client.cursor;
        self.client.cursor = (x, y);
        let held = shift.then(|| {
            sunrise_client_input::modifiers::hold(
                &mut self.client.modifiers,
                &mut self.client.physical_keys,
                KeyCode::ShiftLeft,
            )
        });
        self.click_inventory(lp, right);
        if let Some(held) = held {
            sunrise_client_input::modifiers::restore(
                &mut self.client.modifiers,
                &mut self.client.physical_keys,
                held,
            );
        }
        self.client.cursor = saved;
    }
    pub(in crate::game::client_side) fn gui_origin(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Result<(f32, f32)> {
        let size = self
            .client
            .renderer
            .0
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
            .ok_or("no renderer yet")?;
        Ok(self.inventory_origin_in(lp, self.gui_frame_for(size).size()))
    }
    fn send_use_item_on_block(&mut self, lp: &mut crate::game::ClientTurn, pos: [i32; 3]) {
        let sequence = self.next_sequence();
        self.send(
            lp,
            sunrise_protocol::packets::play::Serverbound::UseItemOn(
                sunrise_protocol::packets::play::UseItemOn {
                    hand: 0,
                    pos,
                    face: 1,
                    cursor: [0.5, 1.0, 0.5],
                    inside: false,
                    world_border: false,
                    sequence,
                },
            ),
        );
    }
    /// Commands not known to control.rs; None when unknown here too.
    pub(in crate::game::client_side) fn station_command(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        words: &[&str],
    ) -> Result<Option<Value>> {
        let arg = |i: usize| {
            words
                .get(i)
                .copied()
                .ok_or_else(|| format!("{} needs more arguments", words[0]))
        };
        let flag = |name: &str| words.iter().skip(1).any(|w| *w == name);
        let ok = || Ok(Some(json!({ "ok": true })));
        match words.first().copied().unwrap_or("") {
            "xp" => {
                let n: i32 = arg(1)?.parse()?;
                let server = self
                    .client
                    .integrated
                    .as_ref()
                    .ok_or("xp requires a single-player world")?;
                let level = server
                    .ask(|reply| {
                        OwnerRequest::Control(ControlRequest::GiveLevels { levels: n, reply })
                    })
                    .ok_or(NO_ANSWER)??;
                Ok(Some(json!({ "ok": true, "level": level })))
            }
            "setblock" => {
                let pos = [arg(1)?.parse()?, arg(2)?.parse()?, arg(3)?.parse()?];
                let name = id(arg(4)?);
                if !self.set_state_named(lp, pos, &name, &[])? {
                    return Err(format!("cannot place {name}").into());
                }
                if let Some(entity) = sunrise_level::containers::BlockEntity::for_block(&name) {
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .insert((pos[0], pos[1], pos[2]), entity);
                }
                lp.common
                    .lv
                    .world
                    .modified
                    .insert((pos[0] >> 4, pos[2] >> 4));
                ok()
            }
            "use" => {
                let pos = [arg(1)?.parse()?, arg(2)?.parse()?, arg(3)?.parse()?];
                if self.client.remote.is_some() {
                    self.send_use_item_on_block(lp, pos);
                } else {
                    return Err("not connected to a world".into());
                }
                Ok(Some(
                    json!({ "ok": true, "station": lp.common.pl.station.as_ref().map(|s| format!("{:?}", s.kind)) }),
                ))
            }
            "click-slot" => {
                let slot: usize = arg(1)?.parse()?;
                let (ox, oy) = self.gui_origin(lp)?;
                let (sx, sy) = self.slot_position(lp, slot);
                self.click_at(
                    lp,
                    ox + sx + 8.0,
                    oy + sy + 8.0,
                    flag("right"),
                    flag("shift"),
                );
                ok()
            }
            "click-gui" => {
                let (x, y): (f32, f32) = (arg(1)?.parse()?, arg(2)?.parse()?);
                let (ox, oy) = self.gui_origin(lp)?;
                self.click_at(lp, ox + x, oy + y, flag("right"), flag("shift"));
                ok()
            }
            "type" => {
                let text = words[1..].join(" ");
                self.station_text(lp, Some(&text), false);
                ok()
            }
            "type-back" => {
                self.station_text(lp, None, true);
                ok()
            }
            "enchant" => {
                let e = id(arg(1)?);
                let level: u32 = arg(2)?.parse()?;
                if self.stations().enchantments.get(&e).is_none() {
                    return Err(format!("unknown enchantment {e}").into());
                }
                let held = lp.common.pl.inventory[lp.common.pl.selected]
                    .as_mut()
                    .ok_or("no held item")?;
                held.enchant(&e, level);
                self.apply_equipment(lp);
                ok()
            }
            "book" => Ok(Some(self.book_control(lp, words.get(1).copied())?)),
            "potion" => {
                let stack = ItemStack::new(&id(arg(1)?), 1).with_potion(&id(arg(2)?));
                let rest = self.add_stack_to_inventory(lp, stack);
                Ok(Some(json!({ "ok": rest.is_none() })))
            }
            "menu" => {
                let slots: Vec<Value> = self
                    .slots(lp)
                    .into_iter()
                    .filter_map(|i| {
                        let s = if i == 200 {
                            self.craft_result(lp)
                        } else {
                            self.slot_mut(lp, i).clone()
                        };
                        s.map(|s| json!({ "slot": i, "stack": stack_json(&s) }))
                    })
                    .collect();
                Ok(Some(json!({
                    "screen": if self.client.screen == Screen::Inventory { "inventory" } else { "other" },
                    "station": lp.common.pl.station.as_ref().map(|s| format!("{:?}", s.kind)),
                    "name": lp.common.pl.station.as_ref().map(|s| s.name.clone()),
                    "info": self.station_info(lp),
                    "carried": lp.common.pl.carried.as_ref().map(stack_json),
                    "level": lp.common.pl.experience.level,
                    "xp_seed": self.level.xp_seed,
                    "slots": slots,
                })))
            }
            "effect" => {
                let effect = if arg(1)? == "clear" {
                    None
                } else {
                    let def = sunrise_level::brewing::effect(arg(1)?).ok_or("unknown effect")?;
                    let seconds: i32 = arg(2)?.parse()?;
                    let amp: i32 = words.get(3).map_or(Ok(0), |a| a.parse())?;
                    Some(sunrise_level::effects::EffectInstance::new(
                        def.id,
                        seconds * 20,
                        amp,
                    ))
                };
                let server = self
                    .client
                    .integrated
                    .as_ref()
                    .ok_or("effect requires a single-player world")?;
                server
                    .ask(|reply| {
                        OwnerRequest::Control(ControlRequest::StationEffect { effect, reply })
                    })
                    .ok_or(NO_ANSWER)??;
                ok()
            }
            "trade" => {
                let profession = arg(1)?.trim_start_matches("minecraft:").to_owned();
                if !sunrise_sim::mobs::villager::profession_table()
                    .entries()
                    .iter()
                    .any(|p| p.trade_set.as_deref() == Some(profession.as_str()))
                {
                    return Err(format!("unknown profession {profession}").into());
                }
                let level: i32 = words.get(2).map_or(Ok(1), |l| l.parse())?;
                let variant = id(words.get(3).copied().unwrap_or("plains"));
                self.open_preview_merchant(lp, &profession, &variant, level);
                ok()
            }
            "effects" => Ok(Some(
                json!({ "effects": self.effects_json(lp), "health": lp.common.pl.player.as_ref().map(|p| p.health.health()) }),
            )),
            "mount-menu" => {
                let eye = self.common.eye_position(&lp.common).ok_or("no player")?;
                let store = &self.client.replica_store;
                let (key, _) = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .filter(|(_, m)| sunrise_sim::mobs::equine::is_equine(m.species()))
                    .filter_map(|(key, m)| {
                        let c = m.center(store.base(key)?);
                        let d = (c.x - eye[0]).powi(2)
                            + (c.y - eye[1]).powi(2)
                            + (c.z - eye[2]).powi(2);
                        Some((key, d))
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .ok_or("no horse around")?;
                if flag("tame") {
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(key)
                        .ok_or("no horse around")?
                        .extra
                        .tame = true;
                }
                if flag("chest") {
                    let store = &self.client.replica_store;
                    let mob = lp.common.lv.bodies.mobs.get(key).ok_or("no horse around")?;
                    let base = *store.base(key).ok_or("no horse around")?;
                    let mut work = sunrise_sim::mobs::MobSyncedWork::lend(
                        &base,
                        store.cold(key).ok_or("no horse around")?,
                        store.body(key).ok_or("no horse around")?,
                    )
                    .ok_or("no horse around")?;
                    if let Some(species) = work.species_mut() {
                        species.set_chested(true);
                    }
                    let mut edit = self.client.replica_store.edit();
                    let mut synced = edit
                        .synced(sunrise_sim::store::occupant::ClientOccupant(key))
                        .ok_or("no horse around")?;
                    work.write_back(mob, &base, &mut synced);
                }
                let tags = self
                    .client
                    .remote
                    .as_ref()
                    .and_then(|r| r.tag_generation())
                    .cloned()
                    .ok_or("the world has no synced tags")?;
                self.open_mount_menu(lp, key, &tags);
                ok()
            }
            "close" => {
                self.close_container_client(lp);
                self.set_screen(lp, Screen::Playing);
                self.capture(lp, true);
                ok()
            }
            _ => Ok(None),
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
