use super::*;
use crate::game::server_side::composter::ComposterUse;
use sunrise_gameplay_common::game::native_hooks::block_use_item_on::GameHooks as _;
use sunrise_gameplay_common::game::native_hooks::block_use_without_item::GameHooks as _;
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
use sunrise_gameplay_common::game::remote::dry_level::DryLevelGameExt1 as _;
use sunrise_gameplay_common::game::{api_values, native_hooks};

impl crate::game::ServerGame<'_> {
    /// `Level.playSound(player, ...)`: a guest's client already predicted the
    /// fire-starter sound, so play it locally on the server and forward it to
    /// the other guests without leaving it in the broadcast capture.
    pub(in crate::game::server_side) fn play_block_use_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        sound: &str,
        at: [f64; 3],
        pitch: f32,
    ) {
        if self.server.players.actor_conn().is_some() {
            lp.pl
                .out
                .block_sounds
                .push((sound.to_owned(), at, 1.0, pitch));
        } else {
            self.server_play_sound(sound, at, 1.0, pitch);
        }
    }

    /// One hand's turn in `startUseItem`: `useItemOn` the block aimed at,
    /// then `useItem`. Whether the click ends here (it acted or failed).
    pub fn use_hand(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        block_hit: Option<&Hit>,
    ) -> Result<bool> {
        if self.server.guest_use.is_none()
            && let Some(hit) = block_hit
        {
            return self.use_target_then_item(lp, hit);
        }
        self.server.use_failed = false;
        // isSecondaryUseActive with something in either hand keeps blocks
        // from reacting.
        let sneaking = self.server_acting_sneak(lp);
        let hands_full = self
            .common
            .stack_in(&lp.common, lp.common.pl.selected)
            .is_some()
            || lp.common.pl.offhand.is_some();
        let mut anchor_passed = false;
        // Native mods, where ServerPlayerGameMode.useItemOn starts
        // (RightClickBlock): a cancel answers for the block and the item, and
        // its PASS goes on to Item.use, which a guest's UseItem asks for.
        // A slow tick's line names the phase of a use that took it (#8669): the
        // mods' hook, the block's own use, then the item's.
        use mod_api::InteractionResult as Answer;
        use mod_api::TriState;
        let on_block = matches!(self.server.guest_use, Some(GuestUse::OnBlock { .. }));
        let mut block_hit = block_hit;
        let (mut use_block, mut use_item) = (TriState::Default, TriState::Default);
        let block_phase = sunrise_level::spans::guard("use_block");
        if let Some(hit) = block_hit {
            let held = self.common.held(&lp.common).cloned();
            let answer = sunrise_level::spans::time("use_mods", || {
                self.right_click_block(lp, hit, self.common.hand, held.as_ref())
            });
            match answer {
                native_hooks::BlockClickAnswer::Go {
                    use_block: block,
                    use_item: item,
                } => (use_block, use_item) = (block, item),
                native_hooks::BlockClickAnswer::Canceled(answer)
                    if answer.consumes_action() || answer == Answer::Fail =>
                {
                    self.swing_for_result(lp, answer);
                    self.server.use_failed = answer == Answer::Fail;
                    return Ok(true);
                }
                // A canceled PASS permits Item.use but never reaches ItemStack.useOn.
                native_hooks::BlockClickAnswer::Canceled(_) if on_block => return Ok(false),
                native_hooks::BlockClickAnswer::Canceled(_) => {
                    (use_block, use_item) = (TriState::False, TriState::False);
                }
            }
        }
        // ServerPlayerGameMode.useItemOn: the held item's onItemUseFirst, when RightClickBlock didn't deny the item, ahead of the sneak gate and every block behaviour. Any non-PASS answer ends this hand's block interaction.
        if use_item.or(true)
            && let Some(hit) = block_hit
            && let Some(held) = self.common.held(&lp.common).cloned()
            && let Ok(Some(answer)) = self.item_use_first(lp, hit, self.common.hand, &held)
            && answer != Answer::Pass
        {
            self.swing_for_result(lp, answer);
            self.server.use_failed = answer == Answer::Fail;
            return Ok(answer.consumes_action() || answer == Answer::Fail);
        }
        // ServerPlayerGameMode.useItemOn: after the spectator and sneak gates, BlockState.useItemOn first. ITEM_USED_ON_BLOCK sees the stack from before it, whichever phase consumes.
        let held = self.common.held(&lp.common).cloned();
        let empty = ItemStack::new("minecraft:air", 0);
        let before = held.as_ref().unwrap_or(&empty);
        if use_block.or(!(sneaking && hands_full))
            && let Some(hit) = block_hit
        {
            let state = lp.common.lv.world.block(hit.pos[0], hit.pos[1], hit.pos[2]);
            let mut block_answer = self.use_item_on_block(
                lp,
                hit,
                self.common.hand,
                held.as_ref(),
                mod_api::UsePhase::Block,
            );
            if block_answer.is_none()
                && mod_api::__private::has_part_hook(mod_api::HookId::UseItemOn)
                && api_values::block_state::block_listens(mod_api::HookId::UseItemOn, state)
                && let Ok(snapshot) = held.try_into_api()
            {
                let click = self.block_click(lp, hit, self.common.hand, snapshot.as_ref());
                self.native_use_item_on(lp, state, &click, &mut block_answer);
            }
            let mut chains_sign = false;
            if block_answer.is_none() {
                // TntBlock.useItemOn belongs to the block phase, before
                // ItemStack.useOn's adventure can_place_on gate. It reads the
                // hand as the block phase's listeners left it, as
                // `state.useItemOn(player.getItemInHand(hand), ...)` does.
                if let Some(stack) = self.common.held(&lp.common).cloned()
                    && self.ignite_tnt(lp, &stack)?
                {
                    return Ok(true);
                }
                match self.use_cauldron(lp, hit.pos)? {
                    (sunrise_sim::cauldron::Outcome::Success, by_mod) => {
                        // The client predicts the vanilla entries, not a mod's handler.
                        if by_mod {
                            self.swing_arm(lp);
                        } else {
                            self.swing_arm_predicted(lp);
                        }
                        return Ok(true);
                    }
                    (sunrise_sim::cauldron::Outcome::Consume, _) => return Ok(true),
                    (sunrise_sim::cauldron::Outcome::Pass, _) => {}
                }
                if let Some(placed) = self.use_on_campfire(lp, hit.pos)? {
                    if placed {
                        self.swing_arm(lp);
                    }
                    return Ok(true);
                }
                if self.use_lectern(lp, hit.pos, held.as_ref()) {
                    self.swing_arm(lp);
                    return Ok(true);
                }
                if self.use_sign_applicator(lp, hit.pos, held.as_ref()) {
                    self.swing_arm(lp);
                    return Ok(true);
                }
                if self.use_golem_statue(lp, hit.pos, held.as_ref()) {
                    self.swing_arm_predicted(lp);
                    return Ok(true);
                }
                if let Some(swings) = self.use_shelf(lp, hit) {
                    self.trigger_block(lp, "minecraft:item_used_on_block", hit.pos, before);
                    if swings {
                        self.swing_arm(lp);
                    }
                    return Ok(true);
                }
                match self.use_composter(lp, hit.pos, held.as_ref()) {
                    ComposterUse::Used => {
                        self.swing_arm_predicted_main(lp);
                        return Ok(true);
                    }
                    ComposterUse::Refused => return Ok(true),
                    ComposterUse::Pass => {}
                }
                if self.use_vault(lp, hit.pos, held.as_ref())? {
                    self.swing_arm(lp);
                    return Ok(true);
                }
                if self.use_pumpkin(lp, hit.pos, hit.face, held.as_ref())? {
                    self.swing_arm_predicted(lp);
                    return Ok(true);
                }
                if self.use_beehive(lp, hit.pos, held.as_ref())? {
                    // The client predicts the bottle, not the shears.
                    if held
                        .as_ref()
                        .is_some_and(|s| &*s.item == "minecraft:glass_bottle")
                    {
                        self.swing_arm_predicted_main(lp);
                    } else {
                        self.swing_arm(lp);
                    }
                    return Ok(true);
                }
                if self.use_campfire_douse(lp, hit, held.as_ref())? {
                    self.swing_arm_predicted(lp);
                    return Ok(true);
                }
                block_answer = self.use_redstone_ore(lp, hit, held.as_ref())?;
                match self.use_respawn_anchor(lp, hit.pos, held.as_ref())? {
                    respawn_anchor::AnchorUse::Charged => {
                        self.swing_arm_predicted(lp);
                        return Ok(true);
                    }
                    // The main hand passes; its item is used, then the off hand's glowstone.
                    respawn_anchor::AnchorUse::Pass => anchor_passed = true,
                    respawn_anchor::AnchorUse::Other => {}
                }
                // Hanging signs chain on ceiling undersides and wall edges unless click commands run.
                chains_sign = self.chains_hanging_sign(lp, hit.pos, hit.face, held.as_ref());
            }
            if block_answer.is_none() {
                use sunrise_world::level::UseBranch::ItemOn;
                block_answer = self
                    .use_jukebox(lp, hit.pos, state, held.as_ref(), ItemOn)
                    .or_else(|| self.use_decorated_pot(lp, hit.pos, state, held.as_ref(), ItemOn))
                    .or_else(|| self.use_chiseled_bookshelf(lp, hit, state, held.as_ref(), ItemOn));
            }
            // TRY_WITH_EMPTY_HAND: only the main hand's turn uses the block itself (useWithoutItem). The block's item behaviour hears both hands.
            if !anchor_passed
                && !chains_sign
                && (self.common.hand == Hand::Main || block_answer.is_some())
            {
                let face = match hit.face {
                    [0, 1, 0] => Direction::Up,
                    [0, -1, 0] => Direction::Down,
                    [0, 0, -1] => Direction::North,
                    [0, 0, 1] => Direction::South,
                    [-1, 0, 0] => Direction::West,
                    _ => Direction::East,
                };
                let player = self.use_context(lp);
                let block_hit = sunrise_core::geometry::BlockHit {
                    block: BlockPos::new(hit.pos[0], hit.pos[1], hit.pos[2]),
                    direction: face,
                    location: Vec3::new(hit.point[0], hit.point[1], hit.point[2]),
                    inside: hit.inside,
                };
                let item = held.as_ref().map(|s| s.item.to_string());
                let adds_candle = self.with_level(lp, |b, _, _| {
                    b.cake_candle_state(state, item.as_deref()).is_some()
                });
                let pots_flower = self.with_level(lp, |b, _, _| {
                    b.potted_flower_state(state, item.as_deref()).is_some()
                });
                let sign_consumes = self.sign_consumes_click(lp, hit.pos);
                use sunrise_world::level::{InteractionResult, UseBranch};
                // The mod result that settled the use, whose own swing source applies.
                let mut answered = block_answer;
                let item_result = match block_answer {
                    Some(answer) => {
                        native_hooks::block_use_result(answer, mod_api::LogicalSide::Server)
                    }
                    None => self.with_level(lp, |b, level, ticks| {
                        b.block_use_item_on(level, ticks, state, block_hit, player, item.as_deref())
                    }),
                };
                let mut empty_template_ran = false;
                let (result, branch) = if let Some(result) = item_result {
                    (result, UseBranch::ItemOn)
                } else if self.common.hand == Hand::Main {
                    let mut empty_answer = None;
                    if mod_api::__private::has_part_hook(mod_api::HookId::UseWithoutItem)
                        && api_values::block_state::block_listens(
                            mod_api::HookId::UseWithoutItem,
                            state,
                        )
                        && let Ok(snapshot) = self.common.held(&lp.common).try_into_api()
                    {
                        let click = self.block_click(lp, hit, self.common.hand, snapshot.as_ref());
                        self.native_use_without_item(lp, state, &click, &mut empty_answer);
                    }
                    if empty_answer.is_none()
                        && self
                            .common
                            .res
                            .behaviours()
                            .data(state)
                            .is(sunrise_world::level::classes::Class::Fence)
                        && self.use_knot(lp, hit.pos, false)
                    {
                        self.trigger_default_block_use(lp, hit.pos);
                        return Ok(true);
                    }
                    let answer = empty_answer.or_else(|| {
                        self.use_jukebox(lp, hit.pos, state, None, UseBranch::WithoutItem)
                            .or_else(|| {
                                self.use_decorated_pot(
                                    lp,
                                    hit.pos,
                                    state,
                                    None,
                                    UseBranch::WithoutItem,
                                )
                            })
                            .or_else(|| {
                                self.use_chiseled_bookshelf(
                                    lp,
                                    hit,
                                    state,
                                    None,
                                    UseBranch::WithoutItem,
                                )
                            })
                    });
                    answered = answer;
                    let result = if let Some(answer) = answer {
                        native_hooks::block_use_result(answer, mod_api::LogicalSide::Server)
                            .unwrap_or(InteractionResult::Pass)
                    } else {
                        empty_template_ran = true;
                        let player = self.use_context(lp);
                        let actor = self.acting_loot_facts(lp);
                        self.with_block_use_level(lp, |b, level, ticks| {
                            level.interacting = actor.clone();
                            b.use_without_item(level, ticks, state, block_hit, player)
                        })
                    };
                    (result, UseBranch::WithoutItem)
                } else {
                    (InteractionResult::Pass, UseBranch::ItemOn)
                };
                self.server_process_level_events(lp)?;
                // CakeBlock.useItemOn: the candle is used up and counted.
                if block_answer.is_none()
                    && adds_candle
                    && result == sunrise_world::level::InteractionResult::Success
                    && let Some(used) = held.as_ref()
                {
                    self.award_stat(lp, "used", &used.item, 1);
                    self.consume_held(lp);
                }
                // FlowerPotBlock.useItemOn: the plant is potted, used up, and counted.
                if block_answer.is_none()
                    && pots_flower
                    && result == sunrise_world::level::InteractionResult::Success
                    && let Some(used) = held.as_ref()
                {
                    self.award_stat(lp, "used", &used.item, 1);
                    self.award_custom_stat(lp, "pot_flower", 1);
                    self.consume_held(lp);
                    if let (Some(player), Some(name)) = (
                        self.server.players.actor_uuid(),
                        self.server.players.actor_name().map(str::to_owned),
                    ) {
                        self.native_player_flower_pot_manipulate(
                            lp, player, &name, hit.pos, &used.item,
                        );
                    }
                }
                // These effects belong to the vanilla method, not its Part replacement.
                if empty_template_ran && result == sunrise_world::level::InteractionResult::Success
                {
                    let name = self
                        .common
                        .res
                        .facts()
                        .get(lp.common.lv.world.block(hit.pos[0], hit.pos[1], hit.pos[2]))
                        .name
                        .clone();
                    match &*name {
                        "minecraft:note_block" => self.award_custom_stat(lp, "tune_noteblock", 1),
                        "minecraft:bell" => self.award_custom_stat(lp, "bell_ring", 1),
                        _ => {}
                    }
                }
                let sign_passes = empty_template_ran
                    && branch == UseBranch::WithoutItem
                    && self.common.res.facts().get(state).sign_form().is_some()
                    && !sign_consumes;
                if result.consumes_action() && !sign_passes {
                    // ServerPlayerGameMode.useItemOn: ITEM_USED_ON_BLOCK with the stack before the use, or DEFAULT_BLOCK_USE.
                    match branch {
                        sunrise_world::level::UseBranch::ItemOn => {
                            self.trigger_block(lp, "minecraft:item_used_on_block", hit.pos, before);
                        }
                        sunrise_world::level::UseBranch::WithoutItem => {
                            self.trigger_default_block_use(lp, hit.pos);
                        }
                    }
                    if result.should_swing() {
                        // SUCCESS swings on the client too; the beds, light, respawn anchor and sign's own uses are SUCCESS_SERVER.
                        let server_only = match answered {
                            Some(answer) => answer == Answer::SuccessServer,
                            None => {
                                server_only_block_use(self.common.res.facts().get(state), branch)
                            }
                        };
                        if server_only {
                            self.swing_arm(lp);
                        } else {
                            self.swing_arm_predicted(lp);
                        }
                    }
                    return Ok(true);
                }
            }
        }
        // The block passed or was skipped, independently of what ItemStack.useOn
        // is about to answer. Record this on the current guest turn only.
        if let Some(GuestUse::OnBlock {
            block_fell_through, ..
        }) = &mut self.server.guest_use
        {
            *block_fell_through = true;
        }
        // RightClickBlock's useItem FALSE: no ItemStack.useOn, so only Item.use is left (a guest's UseItem asks for it).
        if !use_item.or(true) {
            if on_block {
                return Ok(false);
            }
            block_hit = None;
        }
        drop(block_phase);
        let _item_phase = sunrise_level::spans::guard("use_item");
        let stack = self.common.held(&lp.common).cloned();
        let info = stack
            .as_ref()
            .and_then(|s| self.items().get(&s.item))
            .cloned();
        if stack.is_some() && info.is_none() {
            return Ok(false);
        }
        // ServerPlayerGameMode.useItem and useItemOn: an item on cooldown is not used (PASS, so the other hand may still act), unless
        // RightClickBlock's useItem TRUE forces a block click's useOn, even with an empty hand (the broadcast phase can still handle it).
        let forced = on_block && use_item == TriState::True;
        if !forced
            && stack
                .as_ref()
                .zip(info.as_ref())
                .is_none_or(|(stack, info)| {
                    lp.common
                        .pl
                        .cooldowns
                        .is_on_cooldown(&sunrise_items::cooldowns::group(
                            stack,
                            info.use_cooldown.as_ref(),
                        ))
                })
        {
            return Ok(false);
        }
        // ItemStack.useOn: adventure's predicate selects Item.useOn before its event and Part, not just before the eventual block placement.
        if let Some(hit) = block_hit
            && !self.may_build(lp)
            && !self.can_place_on_in_adventure(lp, hit.pos)
        {
            if on_block {
                return Ok(false);
            }
            block_hit = None;
        }
        // Native mods, where ItemStack.useOn and Item.use start: the block aimed at had its turn, and the item is off cooldown. A guest's
        // UseItemOn reaches only useOn, its UseItem only use.
        if let Some(hit) = block_hit
            && let Some(answer) = self.use_item_on_block(
                lp,
                hit,
                self.common.hand,
                stack.as_ref(),
                mod_api::UsePhase::ItemAfterBlock,
            )
        {
            if answer.consumes_action() {
                self.trigger_block(lp, "minecraft:item_used_on_block", hit.pos, before);
                self.swing_for_result(lp, answer);
                return Ok(true);
            }
            if answer == Answer::Fail {
                self.server.use_failed = true;
                return Ok(true);
            }
            if on_block {
                return Ok(false);
            }
            block_hit = None;
        }
        // An empty stack has no item Part or vanilla Item.useOn implementation.
        let (Some(stack), Some(info)) = (stack, info) else {
            return Ok(false);
        };
        if let Some(hit) = block_hit
            && let Some(answer) = self.item_on_interaction(lp, hit, self.common.hand, &stack)
        {
            if self.interaction_consumed(lp, answer) {
                self.trigger_block(lp, "minecraft:item_used_on_block", hit.pos, before);
                return Ok(true);
            }
            if answer == Answer::Fail {
                self.server.use_failed = true;
                return Ok(true);
            }
        }
        if let Some(used) = self.use_item_fallthrough(lp, &stack, on_block) {
            return Ok(used);
        }
        // LeadItem.useOn follows the block and the item's override, including
        // when sneaking bypassed the block's useWithoutItem.
        if block_hit.is_some() && &*stack.item == "minecraft:lead" && self.interact_knot(lp) {
            return Ok(true);
        }
        // ItemStack.useOn: after the block's own useItemOn/useWithoutItem
        // passed, and only where the player may use an item on that block.
        // DebugStickItem.useOn cycles the selected property.
        let may_use_on = block_hit.is_some_and(|hit| self.may_use_on(lp, hit.pos));
        if may_use_on
            && let Some(hit) = block_hit
            && let Some(success) = self.debug_stick_use_on(lp, hit.pos)?
        {
            // `Minecraft.startUseItem`: the stick's client-side `useOn` is
            // SUCCESS, so the actor's hand swings; a remote guest swings in
            // its own client, not on the server.
            if self.server.players.actor_conn().is_none() {
                self.swing_arm(lp);
            }
            if success {
                // `ServerPlayerGameMode.useItemOn`: a consuming `useOn` triggers ITEM_USED_ON_BLOCK.
                self.trigger_block(lp, "minecraft:item_used_on_block", hit.pos, before);
            } else {
                // DebugStickItem.useOn's FAIL.
                self.server.use_failed = true;
            }
            return Ok(true);
        }
        if may_use_on && self.use_bone_meal(lp, &stack)? {
            return Ok(true);
        }
        // ShearsItem.useOn: shears crop a growing plant's head to its top age.
        if may_use_on
            && let Some(hit) = block_hit
            && self.shears_crop(lp, hit.pos, &stack)?
        {
            return self.finish_item_block_use(lp, block_hit, before);
        }
        // A guest's UseItemOn stops at ItemStack.useOn: what Item.use does
        // (throw, drink, eat, raise, equip) waits for its UseItem.
        let spawn_egg = self.is_spawn_egg(&stack);
        use sunrise_sim::first_person_sim::UseResult;
        let swings = lp.common.pl.swings_started;
        match self.use_tool(lp, &stack, block_hit.is_some())? {
            UseResult::Success { swing } => {
                if (UseResult::Success { swing }).should_swing(swings, lp.common.pl.swings_started)
                {
                    self.swing_arm(lp);
                }
                return self.finish_item_block_use(lp, block_hit, before);
            }
            UseResult::Fail => {
                self.server.use_failed = true;
                return Ok(true);
            }
            UseResult::Pass => {}
        }
        // PotionItem.useOn comes before PotionItem.use's drink.
        if may_use_on
            && let Some(hit) = block_hit
            && self.use_water_bottle_on_block(lp, hit.pos, hit.face, &stack)?
        {
            return Ok(true);
        }
        // a mod's item used over time: its Item.use, once a block item's
        // useOn had its turn.
        if !on_block
            && (info.block.is_none() || block_hit.is_none())
            && self.start_mod_use(lp, &stack)
        {
            return Ok(true);
        }
        if (!on_block && self.use_potion_item(lp, &stack)?)
            || ((!on_block || (spawn_egg && block_hit.is_some())) && self.throw_item(lp, &stack)?)
        {
            return Ok(true);
        }
        // BrushItem.useOn: brushing starts on the block aimed at (CONSUME).
        if block_hit.is_some() && &*stack.item == "minecraft:brush" {
            self.start_using_item(lp);
            return Ok(true);
        }
        if !on_block
            && (self.raise_shield(lp, self.common.held_slot(&lp.common))
                || self.use_fishing_rod(lp, &stack)
            || self.use_crossbow(lp, &stack)
            || self.use_trident(lp, &stack)
            || self.use_spear(lp, &stack)
            || self.boost_firework(lp, &stack)
            || self.use_empty_map(lp, &stack)
                || self.use_book(lp, &stack)
                // KnowledgeBookItem.use: the recipes it names become known.
                || self.use_knowledge_book(lp, &stack)
                // Block items (heads, carved pumpkins) aimed at a block are
                // placed first (useItemOn before useItem).
                || (!(info.block.is_some() && block_hit.is_some())
                    && self.equip_from_hand(lp, &stack)))
        {
            return Ok(true);
        }
        if !on_block && &*stack.item == "minecraft:spyglass" {
            self.use_spyglass(lp);
            return Ok(true);
        }
        // FoodOnAStickItem.use with no boost (not riding its mount, or the
        // mount refused): PASS, but counted as a use of the stick.
        if !on_block
            && matches!(
                &*stack.item,
                "minecraft:carrot_on_a_stick" | "minecraft:warped_fungus_on_a_stick"
            )
        {
            self.award_stat(lp, "used", &stack.item, 1);
        }
        // BundleItem.use: startUsingItem, then onUseTick empties it.
        if !on_block && info.bundle {
            self.start_using_item(lp);
            self.swing_arm(lp);
            return Ok(true);
        }
        if !on_block && &*stack.item == "minecraft:goat_horn" {
            self.use_instrument(lp, &stack);
            return Ok(true);
        }
        if !on_block && &*stack.item == "minecraft:bow" {
            // BowItem.use: ArrowNockEvent, then FAIL without ammunition.
            let found_projectile = self.get_projectile(lp, &stack).is_some();
            let has_ammo = found_projectile || lp.common.pl.creative;
            let player = sunrise_sim::lan::playerdata::ints_uuid(self.acting_player_uuid(lp));
            let name = self.acting_player_name(lp).to_owned();
            let (hand, mut cancel) = (self.common.hand, false);
            self.native_arrow_nock(lp, player, &name, &stack, hand, has_ammo, &mut cancel);
            if has_ammo && !cancel {
                self.start_using_item(lp);
            }
            return Ok(true);
        }
        // Block foods attempt placement before starting consumption.
        if !on_block
            && (info.block.is_none() || block_hit.is_none())
            && self.server_start_eating(lp, &info)
        {
            return Ok(true);
        }
        // BoatItem.use also performs its own fluid/block raycast.
        if !on_block && self.place_boat(lp, &stack) {
            return Ok(true);
        }
        // ItemStack.useOn passes in adventure mode unless the item's
        // can_place_on matches the clicked block; Item.use then runs as usual.
        if let Some(hit) = block_hit
            && self.may_use_on(lp, hit.pos)
            && (self.launch_firework(lp, hit, &stack)
                || self.place_minecart(lp, hit, &stack)
                || self.place_painting(lp, hit, &stack)
                || self.place_item_frame(lp, hit, &stack)
                || self.use_lodestone_compass(lp, hit, &stack, before)
                || self.use_map_on_banner(lp, hit, &stack, before)
                || self.place_armor_stand(lp, hit, &stack)
                || self.place_cushion(lp, hit, &stack)
                || self.place_end_crystal(lp, hit, &stack))
        {
            return Ok(true);
        }
        if self.use_ender_eye(lp, &stack, block_hit.is_some())? {
            return Ok(true);
        }
        // PlaceOnWaterBlockItem.use: the lily pad and frogspawn aim at the block
        // or water source the SOURCE_ONLY ray meets and are placed on the
        // position above it.
        let water_placement = matches!(&*stack.item, "minecraft:lily_pad" | "minecraft:frogspawn");
        let water_hit;
        let hit = if water_placement {
            let Some(h) = self.pick_fluid(lp) else {
                return Ok(false);
            };
            water_hit = Hit {
                pos: [h.pos[0], h.pos[1] + 1, h.pos[2]],
                ..h
            };
            &water_hit
        } else {
            let Some(hit) = block_hit else {
                return Ok(false);
            };
            hit
        };
        if info.block.is_none() {
            return Ok(false);
        }
        if !self.may_use_on(lp, hit.pos) {
            // ItemStack.useOn passes in adventure mode; useItem eats.
            return Ok(!on_block && self.server_start_eating(lp, &info));
        }
        // BlockItem.place through the vanilla placement rules.
        let ctx = self.block_place_context(lp, hit, &stack.item, self.server_acting_sneak(lp));
        let Some(placed) = self.place_item_block(lp, &ctx, true, &stack)? else {
            self.server_process_level_events(lp)?;
            // BlockItem.useOn: a consumable that could not be placed is used,
            // which ItemStack.useOn counts as a use of the item.
            if self.server_start_eating(lp, &info) {
                self.award_stat(lp, "used", &stack.item, 1);
            } else {
                // BlockItem.place's FAIL.
                self.server.use_failed = true;
            }
            return Ok(true);
        };
        let pos = placed.context.pos;
        let target = [pos.x, pos.y, pos.z];
        // BlockItem.place's SUCCESS: the client swings with its own prediction.
        self.swing_arm_predicted(lp);
        self.server_process_level_events(lp)?;
        self.award_stat(lp, "used", &stack.item, 1);
        self.check_golem_spawn(lp, target)?;
        self.consume_placed(lp, &stack);
        // ItemStack.useOn applies the pre-use stack's component side effects
        // after the successful placement and its hand replacement.
        self.apply_use_cooldown(lp, &stack);
        Ok(true)
    }
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game::server_side) fn apply_consume_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        consumed: &sunrise_items::items::ItemStack,
        effect: &sunrise_items::items::ConsumeEffect,
        mob: Option<mod_api::LivingRef>,
        user: Option<mod_api::EntityRef>,
    ) -> Option<bool> {
        use sunrise_items::items::ConsumeEffect;
        Some(match effect {
            ConsumeEffect::ApplyEffects {
                effects,
                probability,
            } => {
                // ApplyStatusEffectsConsumeEffect draws from this consumer,
                // even at probability 1 (also in a guest's swapped-in turn).
                let draw = match mob {
                    Some(living) => {
                        let commands::Target::Mob(id) = self.native_living_target(lp, living)?
                        else {
                            return None;
                        };
                        let key = self.mob_key_by_id(lp, id)?;
                        lp.common.lv.bodies.mobs.get_mut(key)?.random.next_float()
                    }
                    None => lp.common.pl.player.as_mut()?.random.next_float(),
                };
                if draw >= *probability {
                    return Some(false);
                }
                let mut changed = false;
                for eff in effects {
                    let Some(def) = sunrise_level::brewing::effect(&eff.id) else {
                        continue;
                    };
                    if eff.duration < -1 {
                        continue;
                    }
                    let mut instance = sunrise_level::effects::EffectInstance::from_def(
                        def,
                        eff.duration,
                        eff.amplifier.clamp(0, 255),
                    );
                    instance.ambient = eff.ambient;
                    instance.visible = eff.show_particles;
                    instance.show_icon = eff.show_icon;
                    if let Some(living) = mob {
                        let commands::Target::Mob(id) = self.native_living_target(lp, living)?
                        else {
                            return None;
                        };
                        changed |= self.add_mob_effect(lp, id, instance, None);
                    } else {
                        changed |= self.add_player_effect(lp, instance);
                    }
                }
                changed
            }
            ConsumeEffect::ClearAllEffects => match mob {
                Some(living) => {
                    let commands::Target::Mob(_) = self.native_living_target(lp, living)? else {
                        return None;
                    };
                    self.living_remove_all_effects(lp, living)
                }
                None => self.remove_player_effects(lp, None),
            },
            ConsumeEffect::RemoveEffects(effects) => {
                let mut changed = false;
                if let Some(living) = mob {
                    let commands::Target::Mob(id) = self.native_living_target(lp, living)? else {
                        return None;
                    };
                    for effect in effects {
                        changed |= sunrise_level::brewing::effect(effect)
                            .is_some_and(|def| self.remove_mob_effect_by_index(lp, id, def.index));
                    }
                } else {
                    for effect in effects {
                        changed |= sunrise_level::brewing::effect(effect)
                            .is_some_and(|def| self.remove_player_effects(lp, Some(def.index)));
                    }
                }
                changed
            }
            ConsumeEffect::TeleportRandomly(teleport) => {
                if mob.is_some() {
                    return None;
                }
                self.teleport_randomly(lp, teleport, consumed)
            }
            ConsumeEffect::PlaySound(sound) => {
                let at = match mob {
                    Some(living) => {
                        let commands::Target::Mob(id) = self.native_living_target(lp, living)?
                        else {
                            return None;
                        };
                        let (_, base) = crate::game::native_mob_refs::mob_row(lp, id)?;
                        base.position()
                    }
                    None => lp.common.pl.player.as_ref()?.position,
                };
                let source = match mob {
                    Some(living) => self.entity_sound_source(lp, living.entity())?,
                    None => mod_api::SoundSource::Players,
                };
                self.queue_consume_sound(lp, sound, BlockPos::containing(at), source)?;
                true
            }
            ConsumeEffect::Native(effect) => {
                user.is_none_or(|user| self.native_consume_effect(lp, effect, consumed, user))
            }
        })
    }

    /// `PlaySoundConsumeEffect.apply` calls the level, not the entity, at the block's centre.
    pub fn queue_consume_sound(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        sound: &sunrise_items::items::ConsumeSound,
        pos: BlockPos,
        source: mod_api::SoundSource,
    ) -> Option<()> {
        use sunrise_items::items::ConsumeSound;
        let (id, inline_range) = match sound {
            ConsumeSound::Registered(id) => (id, None),
            ConsumeSound::Direct { id, range } => (id, Some(*range)),
        };
        let at = [pos.x, pos.y, pos.z].map(|v| f64::from(v) + 0.5);
        let level = self.level(lp, lp.common.lv.dim().id())?;
        self.native_queue_sound(
            lp,
            super::native_level_effects::NativeSoundRequest {
                level,
                sound: id,
                at,
                source,
                volume: 1.0,
                pitch: 1.0,
                except: None,
                entity: None,
                inline_range,
                seed: None,
            },
        )
        .then_some(())
    }
    /// BowItem.releaseUsing: power from charge time, arrows at power * 3, as
    /// many as the weapon's `projectile_count` says, fanned by its
    /// `projectile_spread`.
    pub fn release_bow(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        ticks: u32,
    ) {
        let Some(ammo) = self.get_projectile(lp, stack) else {
            return;
        };
        let mut charge = i32::try_from(ticks).unwrap_or(i32::MAX);
        let mut canceled = false;
        self.native_arrow_loose(lp, stack, true, &mut charge, &mut canceled);
        let Some(power) = item_use::bow_release_power(true, charge, canceled) else {
            return;
        };
        let arrow_slot = ammo.slot;
        let weapon = Some(stack.clone());
        let Some(eye) = self.common.eye_position(&lp.common) else {
            return;
        };
        // BowItem.shootProjectile: shootFromRotation(power * 3, inaccuracy 1).
        let p = Vec3::new(eye[0], eye[1] - 0.1, eye[2]);
        let shooter = self.own_entity_id(lp) as u32;
        let (drawn, debit) = self.draw_weapon_ammo(
            lp,
            stack,
            &ammo.stack,
            shooter,
            "minecraft:player",
            lp.common.pl.creative,
        );
        if drawn.is_empty() {
            return;
        }
        if debit > 0
            && let Some(i) = arrow_slot
        {
            self.consume_player_slot(lp, i, debit);
        }
        let count = drawn.len();
        let spread = self.entity_enchantment_value(
            lp,
            stack,
            shooter,
            "minecraft:player",
            "minecraft:projectile_spread",
            0.0,
        );
        let spread = if spread < 0.0 { 0.0 } else { spread };
        let (velocity, on_ground) = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or((Vec3::ZERO, true), |pl| {
                (self.known_player_movement(lp), pl.ground.on_ground)
            });
        // ProjectileWeaponItem.shoot: an odd count is centred on the view, the
        // arrows alternate either side of it, `direction` flipping per arrow.
        // A count of 0 draws nothing and vanilla skips `shoot` altogether.
        let step = if count <= 1 {
            0.0
        } else {
            2.0 * spread / (count - 1) as f32
        };
        let offset = (count.saturating_sub(1) % 2) as f32 * step / 2.0;
        let mut direction = 1.0f32;
        for (index, ammo) in drawn.iter().enumerate() {
            let kind = sunrise_sim::projectiles::ProjectileKind::for_ammo(
                &ammo.item,
                2.0,
                power >= 1.0,
                dispenser::tipped_effect(ammo),
            );
            let angle = offset + direction * index.div_ceil(2) as f32 * step;
            direction = -direction;
            let mut arrow = sunrise_sim::projectiles::Projectile::new(
                kind,
                p,
                Some(sunrise_sim::mobs::Who::Player),
            );
            // AbstractArrow's constructor asks the weapon for its piercing count.
            let pierce = self.projectile_pierce(lp, stack, ammo);
            arrow.set_arrow_item(ammo);
            if let Some(a) = arrow.arrow.as_mut() {
                a.set_owner(Some(sunrise_sim::mobs::Who::Player));
                a.fired_from_weapon = weapon.clone();
                a.pierce = pierce;
            }
            // Flame: the arrow is spawned burning (EnchantmentHelper.onProjectileSpawned).

            // BowItem.shootProjectile: shootFromRotation(power * 3, inaccuracy 1).
            let mut own = sunrise_sim::save::Constructed::fresh();
            let mut shot_velocity = Vec3::ZERO;
            arrow.shoot_from_rotation(
                &mut shot_velocity,
                &mut own.random,
                lp.common.pl.pitch,
                lp.common.pl.yaw + angle,
                0.0,
                power * 3.0,
                1.0,
                velocity,
                on_ground,
            );
            self.spawn_projectile(lp, arrow, shot_velocity, own, ammo);
            // ProjectileWeaponItem.shoot: one point of wear per arrow, and a
            // bow that breaks mid-volley shoots no more.
            let held = self.common.held(&lp.common).is_some();
            self.damage_held(lp, 1);
            if held && self.common.held(&lp.common).is_none() {
                break;
            }
        }
        // ArrowState posts projectile_shoot on the arrow's first tick.
        let pitch =
            1.0 / (lp.common.lv.world.random.get_mut().next_float() * 0.4 + 1.2) + power * 0.5;
        // BowItem.releaseUsing: `playSound(null, getX(), getY(), getZ(), ...)`, at
        // the feet: an eye-height source a few cm from the listener pans hard.
        let feet = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or(eye, |pl| [pl.position.x, pl.position.y, pl.position.z]);
        self.server_play_sound("minecraft:entity.arrow.shoot", feet, 1.0, pitch);
        self.award_stat(lp, "used", "minecraft:bow", 1);
    }
    /// `SpyglassItem.use`: the sound, then start scoping (a mod's `Start`
    /// may refuse that, not the sound).
    pub(in crate::game) fn use_spyglass(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if let Some(p) = lp.common.pl.player.as_ref() {
            let at = [p.position.x, p.position.y, p.position.z];
            self.server_play_sound("minecraft:item.spyglass.use", at, 1.0, 1.0);
        }
        self.award_stat(lp, "used", "minecraft:spyglass", 1);
        self.start_using_item(lp);
    }
}

#[cfg(any(test, feature = "test-support"))]
#[path = "tests/scaffolding_inside_tests.rs"]
pub mod scaffolding_inside_tests;

use sunrise_gameplay_common::game::cake_eligibility::CakeEligibilityGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::SharedGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::use_item_hand::UseItemHandGameExt1 as _;
