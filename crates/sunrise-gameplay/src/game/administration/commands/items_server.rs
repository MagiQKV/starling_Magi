use super::{Arg, Context, R, Target, err};
use crate::game::commands::compute::{command_facts, loan_failed, loot_failed};
pub(in crate::game::server_side) use crate::game::commands::items::Owner;
pub(in crate::game::server_side) use crate::game::commands::items::Slot;
use crate::game::commands::items::mob_slot;
use crate::game::commands::items::*;
use crate::game::commands::{body_by_id, body_by_id_mut, entity_key_of};
use crate::game::loot_facts::{level_id_for_loan, loot_operands};
use crate::game::server_side::ServerTurn;
use crate::game::server_side::level_loan::LevelLoanScope;
use sunrise_core::random::LevelRandom;
use sunrise_game_data::text::Text;
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;
use sunrise_level::world::loan::RandomLoan;
use sunrise_sim::{furnace::FurnaceCooking, scoreboard_cmd::Tracker};
use sunrise_world::loot::access::{LootCx, LootItems, LootOps};
use sunrise_world::loot::bind::{InlineKind, InlineNode, InlineRoot};
use sunrise_world::loot::eval::apply_function;
use sunrise_world::loot::visit::VisitStack;

#[path = "items/slot_sources_server.rs"]
pub(in crate::game) mod slot_sources;

impl crate::game::ServerGame<'_> {
    /// The command source's position, which an item modifier's ORIGIN is.
    fn command_origin(&self, lp: &ServerTurn) -> [f64; 3] {
        self.server
            .command_source
            .clone()
            .unwrap_or_else(|| self.player_source(lp))
            .pos
    }
    /// The modifier argument bound on top of the live generation.
    fn bind_item_modifier(&mut self, lp: &ServerTurn, ctx: &Context) -> R<InlineNode> {
        let modifier = self.item_modifier_arg(ctx, "modifier")?;
        self.bind_command_loot(lp, InlineKind::Modifier, &modifier, "modifier")
            .map_err(|e| err("argument.nbt.invalid", &[&e]))
    }
    /// One bound item modifier on `stack`, drawing from the lent level random; `None` when the stack ends up empty.
    fn modify_stack(
        &mut self,
        lp: &mut ServerTurn,
        modifier: &InlineNode,
        visit: &mut VisitStack,
        stack: ItemStack,
        origin: [f64; 3],
        random: &mut LevelRandom,
    ) -> Result<Option<ItemStack>, String> {
        let InlineRoot::Modifier(id) = modifier.root else {
            return Err("the bound value is not an item modifier".to_owned());
        };
        let tool = stack.clone();
        let mut ops = loot_operands(self, lp)
            .ok_or_else(|| "the world's loot tables are not loaded".to_owned())?;
        let (reads, _pool, mut effects, caps) = ops.split();
        let facts = command_facts(origin, None, Some(&tool));
        let mut cx = LootCx {
            ops: LootOps {
                facts: &facts,
                reads: &reads,
                items: &caps,
                dynamic: None,
                effects: &mut effects,
            },
            stream: random,
        };
        let modified = apply_function(
            &modifier.generation,
            id,
            caps.from_stack(stack),
            &mut cx,
            visit,
        )
        .map_err(|error| error.to_string())?;
        let stack = caps.into_stack(modified);
        Ok((stack.count > 0).then_some(stack))
    }
    /// [`Self::modify_stack`] for a caller whose own loan is parked: it lends the level random for this one stack.
    fn modify_stack_lending(
        &mut self,
        lp: &mut ServerTurn,
        modifier: &InlineNode,
        visit: &mut VisitStack,
        stack: ItemStack,
        origin: [f64; 3],
    ) -> Result<Option<ItemStack>, String> {
        let id = level_id_for_loan(self, lp)
            .ok_or_else(|| "the level is not loaded: its random cannot be lent".to_owned())?;
        let mut scope = LevelLoanScope::<RandomLoan>::open(self, lp, id)
            .map_err(|error| format!("the level random cannot be lent: {error:?}"))?;
        let out = scope.run(|game, lp, loan| {
            game.modify_stack(lp, modifier, visit, stack, origin, &mut loan.random)
        });
        scope
            .finish()
            .map_err(|fault| format!("the level random was not restored: {fault:?}"))?;
        out.map_err(|fault| format!("the level random is not lent: {fault:?}"))?
    }
    pub(in crate::game::server_side) fn block_slot_set(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        p: [i32; 3],
        i: usize,
        stack: Option<ItemStack>,
    ) -> bool {
        let key = (p[0], p[1], p[2]);
        let Some(_) = self.block_container_size(lp, p).filter(|&size| i < size) else {
            return false;
        };
        self.unpack_loot(
            lp,
            sunrise_gameplay_common::game::container_loot_level::LootTarget::Block(key),
            None,
        );
        let book = stack.as_ref().is_none_or(|s| {
            self.items()
                .item_tags
                .get("minecraft:bookshelf_books")
                .is_some_and(|m| m.contains(&*s.item))
        });
        let recipes = match self.server.world_tables.0.as_ref() {
            Some(tables) => &tables.recipes,
            None => self.common.res.recipes(),
        };
        // `ChiseledBookShelfBlockEntity.setItem`: the slot written is the one
        // `updateState` takes, even when its occupancy does not change.
        let mut shelf_slot = None;
        let is_hopper = sunrise_game_data::block_entity_types::factory_block(
            &self
                .common
                .res
                .facts()
                .get(lp.common.lv.world.block(p[0], p[1], p[2]))
                .name,
        ) == "minecraft:hopper";
        match lp.common.lv.world.block_entities.get_mut(&key) {
            Some(BlockEntity::Furnace(f)) if i == 0 => {
                // `AbstractFurnaceBlockEntity.setItem`: only calls `setChanged()`
                // when the input item or components actually changed (or became empty).
                let same = matches!(
                    (&f.items[0], &stack),
                    (Some(old), Some(new)) if old.same_item_same_components(new)
                );
                f.set_input(&self.common.loop_context, recipes, stack);
                if same {
                    lp.common.lv.world.modified.insert((p[0] >> 4, p[2] >> 4));
                    return true;
                }
            }
            Some(BlockEntity::Furnace(f)) => {
                f.items[i] = stack;
                lp.common.lv.world.modified.insert((p[0] >> 4, p[2] >> 4));
                return true;
            }
            Some(BlockEntity::ChiseledBookshelf(_)) if !book => return true,
            Some(BlockEntity::ChiseledBookshelf(b)) => {
                // A book put in, or a stack taken out: `removeItem` only
                // updates the state when it found something.
                let had_book = b.items[i].is_some();
                b.items[i] = stack;
                if had_book || b.items[i].is_some() {
                    shelf_slot = Some(i);
                }
            }
            Some(BlockEntity::Jukebox(_)) => {
                self.jukebox_set_item(lp, p, stack);
                return true;
            }
            Some(BlockEntity::Crafter(c)) => {
                c.disabled[i] = false;
                c.items[i] = stack;
            }
            Some(BlockEntity::Mod(m)) => {
                *m.item_slot_mut(i) = stack;
            }
            Some(BlockEntity::Chest(slots)) if is_hopper => {
                // `HopperBlockEntity.setItem`: writes the slot without calling
                // `setChanged()`, so adjacent comparators do not re-read until
                // another update arrives.
                slots[i] = stack;
                lp.common.lv.world.modified.insert((p[0] >> 4, p[2] >> 4));
                return true;
            }
            Some(entity) => entity.slots_mut()[i] = stack,
            None => return false,
        }
        if let Some(slot) = shelf_slot {
            self.chiseled_bookshelf_update_state(lp, p, slot);
        }
        self.container_changed(lp, key);
        true
    }
    /// `/item replace|fill|override <target> <slots> (with <item> [count] | from <source> <slots>)`.
    pub(in crate::game::server_side) fn cmd_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let mode = ctx
            .literals
            .iter()
            .find(|l| matches!(l.as_str(), "replace" | "fill" | "override"))
            .cloned()
            .unwrap_or_default();
        let targets = self.owner_of(lp, ctx, "target", true)?;
        let Some(Arg::Str(slot_name)) = ctx.get("slots").cloned() else {
            return Ok(0);
        };
        // The items to place.
        let (items, known): (Vec<Option<ItemStack>>, Option<ItemStack>) = if ctx.has("with") {
            let stack = self.item_from_input(ctx)?;
            (vec![stack.clone()], stack)
        } else {
            let sources = self.owner_of(lp, ctx, "source", true)?;
            let Some(Arg::Str(source_slots)) = ctx.get("sourceSlots").cloned() else {
                return Ok(0);
            };
            let mut found = Vec::new();
            for o in &sources {
                for s in self.command_slots(lp, o, &source_slots)? {
                    found.push(self.slot_get(lp, &s));
                }
            }
            if found.is_empty() {
                return Err(match &sources[..] {
                    // ItemCommands.getContainer: a block entity that is no Container
                    // (a sign, a lectern, a beacon) is no source either.
                    [Owner::Block(p)] if self.block_container_size(lp, *p).is_none() => err(
                        "commands.item.source.not_a_container",
                        &[&p[0], &p[1], &p[2]],
                    ),
                    _ if source_slots.starts_with('{') || source_slots.starts_with('[') => {
                        err("commands.item.source.no_such_slot.unnamed", &[])
                    }
                    _ => err("commands.item.source.no_such_slot", &[&source_slots]),
                });
            }
            // ItemCommands.applyModifier on each source stack.
            if ctx.get("modifier").is_some() {
                let modifier = self.bind_item_modifier(lp, ctx)?;
                let origin = self.command_origin(lp);
                let mut visit = VisitStack::default();
                let id = level_id_for_loan(self, lp)
                    .ok_or_else(|| loan_failed("the level is not loaded"))?;
                let mut scope =
                    LevelLoanScope::<RandomLoan>::open(self, lp, id).map_err(loan_failed)?;
                let modified = scope
                    .run(|game, lp, loan| {
                        found
                            .into_iter()
                            .map(|stack| match stack {
                                Some(stack) => game.modify_stack(
                                    lp,
                                    &modifier,
                                    &mut visit,
                                    stack,
                                    origin,
                                    &mut loan.random,
                                ),
                                None => Ok(None),
                            })
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .map_err(loan_failed)?;
                scope.finish().map_err(loan_failed)?;
                found = modified.map_err(loot_failed)?;
            }
            // A source with nothing in the slot contributes air.
            (found, None)
        };
        let mut tracker = Tracker::default();
        let mut selected = 0;
        for o in &targets {
            let slots = self.command_slot_candidates(lp, o, &slot_name)?;
            if slots.is_empty() {
                if let Owner::Block(p) = o
                    && self.block_container_size(lp, *p).is_none()
                {
                    return Err(err(
                        "commands.item.target.not_a_container",
                        &[&p[0], &p[1], &p[2]],
                    ));
                }
                continue;
            }
            let mut changed = 0;
            let mut i = 0;
            for candidate in &slots {
                if let Slot::Contents(parent, component) = &candidate.slot {
                    changed += self.replace_contents(
                        lp,
                        parent,
                        *component,
                        candidate,
                        &mut selected,
                        &mut contents::Provider::new(&items, &mut i, &mode),
                    );
                    continue;
                }
                if !self.select_slot(lp, candidate, &mut selected, false) {
                    continue;
                }
                let slot = &candidate.slot;
                // `fill` cycles through the items; `replace` stops when they
                // run out; `override` empties the rest.
                let item = match mode.as_str() {
                    "fill" => items.get(i % items.len()).cloned().flatten(),
                    "override" => items.get(i).cloned().flatten(),
                    _ => match items.get(i) {
                        Some(x) => x.clone(),
                        None => break,
                    },
                };
                i += 1;
                // ItemStack.isEmpty: air (or a count of 0) is an empty slot.
                // SlotAccess.set counts every slot it sets, the same item too.
                let item = item.filter(|s| &*s.item != "minecraft:air" && s.count > 0);
                if self.slot_set_by_command(lp, slot, item) {
                    changed += 1;
                }
            }
            let h = self.owner_holder(lp, o);
            tracker.track(&h, changed);
            // EntityItemAccessor: a player whose slots changed gets
            // `containerMenu.broadcastChanges` at once, so InventoryChangeTrigger
            // (and its announcement) comes before the command's message.
            if changed > 0
                && matches!(o, Owner::Entity(Target::Player))
                && lp.common.pl.player.is_some()
            {
                self.check_inventory_trigger(lp);
                self.server.cmds.0.broadcast_announced = self.common.adv.announced.len();
            }
        }
        if selected == 0 {
            return Err(
                if slot_name.starts_with('{') || slot_name.starts_with('[') {
                    err("commands.item.target.no_such_slot.unnamed", &[])
                } else {
                    err("commands.item.target.no_such_slot", &[&slot_name])
                },
            );
        }
        let block = matches!(targets.first(), Some(Owner::Block(_)));
        let pos = match targets.first() {
            Some(Owner::Block(p)) => *p,
            _ => [0; 3],
        };
        let zero = match &known {
            Some(k) => err(
                "commands.item.target.failed.known_item",
                // The ItemStack itself is the argument: ItemStack.toString.
                &[&format!("{} {}", k.count, k.item)],
            ),
            None => err("commands.item.target.failed", &[]),
        };
        let name = known.as_ref().map(|k| self.stack_name(k));
        let (message, total) = tracker.message(
            false,
            Some(zero),
            |h, count| {
                let n = Text::literal(count.to_string());
                match (&name, block) {
                    (Some(item), true) => Text::translate(
                        "commands.item.block.replace.success.known_item",
                        &[
                            n,
                            Text::literal(pos[0].to_string()),
                            Text::literal(pos[1].to_string()),
                            Text::literal(pos[2].to_string()),
                            item.clone(),
                        ],
                    ),
                    (None, true) => Text::translate(
                        "commands.item.block.replace.success",
                        &[
                            n,
                            Text::literal(pos[0].to_string()),
                            Text::literal(pos[1].to_string()),
                            Text::literal(pos[2].to_string()),
                        ],
                    ),
                    (Some(item), false) => Text::translate(
                        "commands.item.entity.replace.success.single.known_item",
                        &[n, h.text.clone(), item.clone()],
                    ),
                    (None, false) => Text::translate(
                        "commands.item.entity.replace.success.single",
                        &[n, h.text.clone()],
                    ),
                }
            },
            |c, _| match &name {
                Some(item) => Text::translate(
                    "commands.item.entity.replace.success.multiple.known_item",
                    &[Text::literal(c.to_string()), item.clone()],
                ),
                None => Text::translate(
                    "commands.item.entity.replace.success.multiple",
                    &[Text::literal(c.to_string())],
                ),
            },
        )?;
        self.feedback(lp, message);
        Ok(total)
    }
    /// `/item modify (entity|block) <target> <slot> <modifier>`.
    pub(in crate::game::server_side) fn cmd_item_modify(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let targets = self.owner_of(lp, ctx, "target", true)?;
        let Some(Arg::Str(slot_name)) = ctx.get("slot").cloned() else {
            return Ok(0);
        };
        let modifier = self.bind_item_modifier(lp, ctx)?;
        let origin = self.command_origin(lp);
        let mut visit = VisitStack::default();
        let mut tracker = Tracker::default();
        let mut selected = 0;
        let id =
            level_id_for_loan(self, lp).ok_or_else(|| loan_failed("the level is not loaded"))?;
        let mut scope = LevelLoanScope::<RandomLoan>::open(self, lp, id).map_err(loan_failed)?;
        scope.park().map_err(loan_failed)?;
        for o in &targets {
            let slots = scope
                .run_parked(|g, lp| g.command_slot_candidates(lp, o, &slot_name))
                .map_err(loan_failed)??;
            if slots.is_empty() {
                if let Owner::Block(p) = o
                    && scope
                        .run_parked(|g, lp| g.block_container_size(lp, *p).is_none())
                        .map_err(loan_failed)?
                {
                    return Err(err(
                        "commands.item.target.not_a_container",
                        &[&p[0], &p[1], &p[2]],
                    ));
                }
                continue;
            }
            let mut changed = 0;
            for candidate in &slots {
                if let Slot::Contents(parent, component) = &candidate.slot {
                    let mut failure: R<()> = Ok(());
                    changed += scope
                        .run_parked(|g, lp| {
                            g.modify_contents(
                                lp,
                                parent,
                                *component,
                                candidate,
                                &mut selected,
                                |g, lp, current| {
                                    if failure.is_err() {
                                        return Some(current);
                                    }
                                    match g.modify_stack_lending(
                                        lp,
                                        &modifier,
                                        &mut visit,
                                        current.clone(),
                                        origin,
                                    ) {
                                        Ok(next) => next.map(|mut s| {
                                            s.count = s.count.min(g.stack_max_size(&s));
                                            s
                                        }),
                                        Err(error) => {
                                            failure = Err(loot_failed(error));
                                            Some(current)
                                        }
                                    }
                                },
                            )
                        })
                        .map_err(loan_failed)?;
                    failure?;
                    continue;
                }
                let slot = &candidate.slot;
                // SlotSelector.NON_EMPTY_SLOTS
                let current = scope
                    .run_parked(|g, lp| {
                        if !g.select_slot(lp, candidate, &mut selected, true) {
                            return None;
                        }
                        g.slot_get(lp, slot)
                    })
                    .map_err(loan_failed)?;
                let Some(current) = current else {
                    continue;
                };
                scope.resume().map_err(loan_failed)?;
                let new = scope
                    .run(|g, lp, loan| {
                        g.modify_stack(lp, &modifier, &mut visit, current, origin, &mut loan.random)
                    })
                    .map_err(loan_failed)?;
                scope.park().map_err(loan_failed)?;
                let new = new.map_err(loot_failed)?;
                // CountingModifier counts every slot set; ItemStack.limitSize caps the count.
                let set = scope
                    .run_parked(|g, lp| {
                        let new = new.map(|mut s| {
                            let max = g.stack_max_size(&s);
                            s.count = s.count.min(max);
                            s
                        });
                        g.slot_set_by_command(lp, slot, new)
                    })
                    .map_err(loan_failed)?;
                if set {
                    changed += 1;
                }
            }
            let h = scope
                .run_parked(|g, lp| g.owner_holder(lp, o))
                .map_err(loan_failed)?;
            tracker.track(&h, changed);
        }
        scope.finish().map_err(loan_failed)?;
        if selected == 0 {
            return Err(
                if slot_name.starts_with('{') || slot_name.starts_with('[') {
                    err("commands.item.target.no_such_slot.unnamed", &[])
                } else {
                    err("commands.item.target.no_such_slot", &[&slot_name])
                },
            );
        }
        let pos = match targets.first() {
            Some(Owner::Block(p)) => Some(*p),
            _ => None,
        };
        let (message, total) = tracker.message(
            false,
            Some(err("commands.item.target.failed", &[])),
            |h, count| {
                let n = Text::literal(count.to_string());
                match pos {
                    Some(p) => Text::translate(
                        "commands.item.block.modify.success",
                        &[
                            n,
                            Text::literal(p[0].to_string()),
                            Text::literal(p[1].to_string()),
                            Text::literal(p[2].to_string()),
                        ],
                    ),
                    None => Text::translate(
                        "commands.item.entity.modify.success.single",
                        &[n, h.text.clone()],
                    ),
                }
            },
            |c, _| {
                Text::translate(
                    "commands.item.entity.modify.success.multiple",
                    &[Text::literal(c.to_string())],
                )
            },
        )?;
        self.feedback(lp, message);
        Ok(total)
    }
    /// `ResourceOrIdArgument.getItemModifier`: an inline modifier (SNBT) or
    /// a registered one.
    pub(in crate::game::server_side) fn item_modifier_arg(
        &mut self,
        ctx: &Context,
        name: &str,
    ) -> R<serde_json::Value> {
        let raw = match ctx.get(name) {
            Some(Arg::Resource(s) | Arg::Str(s)) => s.clone(),
            _ => return Err(err("command.failed", &[])),
        };
        if raw.starts_with('{') || raw.starts_with('[') {
            return Self::parse_inline_item_modifier(&raw);
        }
        let id = if raw.contains(':') {
            raw
        } else {
            format!("minecraft:{raw}")
        };
        self.server
            .fns
            .0
            .store
            .item_modifiers
            .get(&id)
            .cloned()
            .ok_or_else(|| {
                err(
                    "argument.resource_or_id.no_such_element",
                    &[&id, &"minecraft:item_modifier"],
                )
            })
    }
    pub fn slot_get(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        s: &Slot,
    ) -> Option<ItemStack> {
        match s {
            Slot::Contents(..) => None,
            Slot::ContentItem(parent, component, index) => {
                let stack = self.slot_get(lp, parent)?;
                component
                    .items(self.res.items(), &stack)
                    .get(*index)
                    .cloned()
                    .flatten()
            }
            Slot::Guest(conn, slot) => self
                .for_player(lp, Target::Guest(*conn), |g, lp| g.slot_get(lp, slot))
                .flatten(),
            Slot::Inv(i) => lp.common.pl.inventory.get(*i).cloned().flatten(),
            Slot::MainHand => lp
                .common
                .pl
                .inventory
                .get(lp.common.pl.selected)
                .cloned()
                .flatten(),
            Slot::Armor(i) => lp.common.pl.armor.get(*i).cloned().flatten(),
            Slot::Offhand => lp.common.pl.offhand.clone(),
            Slot::Equipment(i) => lp.common.pl.equipment.get(*i).cloned(),
            Slot::Ender(i) => lp.pl.ender_items.get(*i).cloned().flatten(),
            Slot::Mob(id, key) => {
                let m = body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.mobs, *id)?;
                m.equipment_stacks()[mob_slot(key)?].clone()
            }
            Slot::Stand(id, i) => {
                body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.armor_stands, *id)?
                    .equipment
                    .get(*i)
                    .cloned()
            }
            Slot::Item(id) => body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.items, *id)
                .map(|e| e.stack.clone())
                .filter(|s| &*s.item != "minecraft:air" && s.count > 0),
            Slot::Dragon(id, i) => {
                body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.dragons, *id)?
                    .equipment
                    .get(*i)
                    .cloned()
            }
            Slot::Frame(id) => {
                body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.item_frames, *id)?
                    .item
                    .clone()
            }
            Slot::Cart(id, i) => self
                .edit_cart_slots(lp, *id, |slots| slots.get(*i).cloned().flatten())
                .flatten(),
            Slot::Block(p, i) => self.loot_inventory_item(lp, (p[0], p[1], p[2]), *i),
        }
    }
    /// The shared slot writer, with stand events suppressed for transactional replay.
    pub(in crate::game::server_side) fn slot_set_with_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        s: &Slot,
        stack: Option<ItemStack>,
        effects: bool,
    ) -> bool {
        if matches!(
            s,
            Slot::Inv(_) | Slot::MainHand | Slot::Armor(_) | Slot::Offhand | Slot::Equipment(_)
        ) {
            let uuid = self.native_acting_id(lp);
            self.journal_player(lp, uuid);
        }
        match s {
            Slot::Contents(..) => false,
            Slot::ContentItem(parent, component, index) => {
                let Some(mut outer) = self.slot_get(lp, parent) else {
                    return false;
                };
                let mut slots = component.items(self.res.items(), &outer);
                let Some(slot) = slots.get_mut(*index) else {
                    return false;
                };
                *slot = stack;
                component.store(self.res.items(), &mut outer, slots);
                self.slot_set(lp, parent, Some(outer))
            }
            Slot::Guest(conn, slot) => self
                .for_player(lp, Target::Guest(*conn), |g, lp| {
                    g.slot_set(lp, slot, stack)
                })
                .unwrap_or(false),
            Slot::Inv(i) if *i < lp.common.pl.inventory.len() => {
                self.stop_use_replaced(lp, *i, stack.as_ref());
                lp.common.pl.inventory[*i] = stack;
                true
            }
            Slot::Inv(_) => false,
            // LivingEntity's equipment SlotAccess: setItemSlot, so onEquipItem.
            Slot::MainHand if lp.common.pl.selected < lp.common.pl.inventory.len() => {
                self.stop_use_replaced(lp, lp.common.pl.selected, stack.as_ref());
                let old = std::mem::replace(
                    &mut lp.common.pl.inventory[lp.common.pl.selected],
                    stack.clone(),
                );
                self.player_on_equip(lp, "mainhand", old.as_ref(), stack.as_ref());
                true
            }
            Slot::MainHand => false,
            Slot::Armor(i) => match lp.common.pl.armor.get_mut(*i) {
                Some(slot) => {
                    let old = std::mem::replace(slot, stack.clone());
                    let name = ["head", "chest", "legs", "feet"][*i];
                    self.player_on_equip(lp, name, old.as_ref(), stack.as_ref());
                    if self.common.transactions.is_empty() {
                        self.apply_equipment(lp);
                    }
                    true
                }
                None => false,
            },
            Slot::Offhand => {
                self.stop_use_replaced(lp, crate::game::shield::OFFHAND_SLOT, stack.as_ref());
                let old = std::mem::replace(&mut lp.common.pl.offhand, stack.clone());
                self.player_on_equip(lp, "offhand", old.as_ref(), stack.as_ref());
                true
            }
            // setItemSlot, so onEquipItem: the equip sound, but no game event
            // for body and saddle.
            Slot::Equipment(i) => {
                let old = lp.common.pl.equipment[*i].clone();
                lp.common.pl.equipment.set(*i, stack.clone());
                self.player_on_equip(
                    lp,
                    sunrise_items::equipment::SLOT_NAMES[*i],
                    old.as_ref(),
                    stack.as_ref(),
                );
                true
            }
            Slot::Ender(i) => match lp.pl.ender_items.get_mut(*i) {
                Some(slot) => {
                    *slot = stack;
                    true
                }
                None => false,
            },
            Slot::Mob(id, key) => {
                let Some(entity) = entity_key_of(&lp.common.lv.store, *id) else {
                    return false;
                };
                let Some(slot) = mob_slot(key) else {
                    return false;
                };
                let Some(m) = lp.common.lv.bodies.mobs.get(entity) else {
                    return false;
                };
                let old = m.equipment_stacks()[slot].clone();
                let first_tick = m.first_tick;
                let Some(at) = lp.common.lv.store.base(entity).map(|base| base.position()) else {
                    return false;
                };
                let at = [at.x, at.y, at.z];
                let same = match (&old, &stack) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.same_item_same_components(b),
                    _ => false,
                };
                let equippable = stack.as_ref().is_some_and(|s| {
                    let data = s.data();
                    !data.is_some_and(|d| d.other("!minecraft:equippable").is_some())
                        && (data.is_some_and(|d| d.other("minecraft:equippable").is_some())
                            || self
                                .items()
                                .get(&s.item)
                                .is_some_and(|i| i.equip_slot.is_some()))
                });
                let Some(m) = lp.common.lv.bodies.mobs.get_mut(entity) else {
                    return false;
                };
                let changed = m.set_equipment_stack(slot, stack);
                if changed && !first_tick && !same && self.common.is_logical_server() {
                    self.mob_equip_event(lp, *id, at, equippable);
                }
                changed
            }
            Slot::Stand(id, i) => {
                // LivingEntity.onEquipItem: all stand slots emit; the new
                // stack's EQUIPPABLE presence chooses equip versus unequip.
                let equippable = stack.as_ref().is_some_and(|s| {
                    let data = s.data();
                    !data.is_some_and(|d| d.other("!minecraft:equippable").is_some())
                        && (data.is_some_and(|d| d.other("minecraft:equippable").is_some())
                            || self
                                .items()
                                .get(&s.item)
                                .is_some_and(|i| i.equip_slot.is_some()))
                });
                let Some(entity) = entity_key_of(&lp.common.lv.store, *id) else {
                    return false;
                };
                let Some(at) = lp.common.lv.store.base(entity).map(|base| base.position()) else {
                    return false;
                };
                let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(entity) else {
                    return false;
                };
                let same = match (a.equipment.get(*i), stack.as_ref()) {
                    (None, None) => true,
                    (Some(old), Some(new)) => old.same_item_same_components(new),
                    _ => false,
                };
                let emit = !a.first_tick && !same;
                if !a.equipment.set(*i, stack) {
                    return false;
                }
                if effects && emit && self.common.is_logical_server() {
                    self.post_game_event(
                        lp,
                        if equippable {
                            "minecraft:equip"
                        } else {
                            "minecraft:unequip"
                        },
                        [at.x, at.y, at.z],
                        sunrise_level::sculk::Context {
                            source: Some(sunrise_sim::mobs::Who::Mob(*id).into()),
                            living: true,
                            ..Default::default()
                        },
                    );
                }
                true
            }
            Slot::Dragon(id, i) => {
                body_by_id_mut(&lp.common.lv.store, &mut lp.common.lv.bodies.dragons, *id)
                    .is_some_and(|d| d.equipment.set(*i, stack))
            }
            Slot::Item(id) => match entity_key_of(&lp.common.lv.store, *id) {
                Some(key) => {
                    let Some(entity) = lp.common.lv.bodies.items.get_mut(key) else {
                        return false;
                    };
                    // `ItemEntity.setItem`: the stack is the entity's.
                    match stack.filter(|s| &*s.item != "minecraft:air" && s.count > 0) {
                        Some(stack) => entity.stack = stack,
                        None => entity.stack = ItemStack::new("minecraft:air", 0),
                    }
                    self.sync_item_slots(lp, key, true);
                    true
                }
                None => false,
            },
            Slot::Frame(id) => match entity_key_of(&lp.common.lv.store, *id) {
                Some(key) if lp.common.lv.bodies.item_frames.contains(key) => {
                    self.set_frame_item(lp, key, stack);
                    true
                }
                _ => false,
            },
            Slot::Cart(id, i) => self
                .edit_cart_slots(lp, *id, |slots| match slots.get_mut(*i) {
                    Some(slot) => {
                        *slot = stack;
                        true
                    }
                    None => false,
                })
                .unwrap_or(false),
            Slot::Block(p, i) => self.block_slot_set(lp, *p, *i, stack),
        }
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::player_equip::PlayerEquipGameExt1 as _;
