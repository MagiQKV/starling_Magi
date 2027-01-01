use serde_json::json;
use sunrise_command::args::ItemInput;
use sunrise_core::position::BlockPos;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
use sunrise_gameplay_common::game::commands_common::Target;

#[test]
#[ignore = "daily"]
fn item_tests_read_prototype_components_under_the_patch() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        lp.common.lv
            .block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command(lp, "forceload add 0 0 15 15"));
        assert!(game.run_command(lp, "setblock 4 199 4 stone"));
        assert!(game.run_command(lp, "setblock 4 200 4 chest{Items:[{Slot:0b,id:\"minecraft:ender_pearl\",count:1},{Slot:1b,id:\"minecraft:ender_pearl\",count:1,components:{\"minecraft:max_stack_size\":17}},{Slot:2b,id:\"minecraft:ender_pearl\",count:1,components:{\"!minecraft:max_stack_size\":{}}},{Slot:3b,id:\"minecraft:iron_sword\",count:1},{Slot:4b,id:\"minecraft:stick\",count:1}]}"));
        let sunrise_level::containers::BlockEntity::Chest(slots) =
            lp.common.lv.world.block_entities.get(&(4, 200, 4)).unwrap()
        else {
            panic!("chest missing")
        };
        let slots = slots.clone();
        let mut failed = Vec::new();
        // Plain, overridden to 17, removed.
        for (term, expected) in [
            ("max_stack_size=16", [true, false, false]),
            ("max_stack_size=17", [false, true, false]),
            ("max_stack_size", [true, true, false]),
            ("!max_stack_size", [false, false, true]),
            ("!max_stack_size=16", [false, true, true]),
        ] {
            for (slot, expected) in expected.into_iter().enumerate() {
                let predicate = ItemInput {
                    id: "minecraft:ender_pearl".into(),
                    tag: false,
                    any: false,
                    components: Some(format!("[{term}]")),
                };
                if game.stack_matches(&predicate, slots[slot].as_ref().unwrap()) != expected {
                    failed.push(format!("direct slot{slot} [{term}]"));
                }
                let command =
                    format!("execute if items block 4 200 4 container.{slot} ender_pearl[{term}]");
                if game.run_command(lp, &command) != expected {
                    failed.push(command);
                }
            }
        }
        if !game.run_command(lp, "execute if items block 4 200 4 container.3 iron_sword[damage=0]") {
            failed.push("default damage=0".into());
        }
        // `DamagePredicate`: `damage~{durability, damage}` on default, patched, removed, and non-damageable stacks.
        assert!(game.run_command(lp, "item replace block 4 200 4 container.5 with minecraft:iron_sword[damage=7]"));
        assert!(game.run_command(lp, "item replace block 4 200 4 container.6 with minecraft:iron_sword[damage=10,max_damage=100]"));
        assert!(game.run_command(lp, "item replace block 4 200 4 container.7 with minecraft:iron_sword[!damage]"));
        assert!(game.run_command(lp, "item replace block 4 200 4 container.8 with minecraft:iron_sword[!max_damage,damage=3]"));
        for (slot, term, expected) in [
            (3, "damage~{}", true),
            (3, "damage~{durability:250}", true),
            (3, "damage~{durability:{max:249}}", false),
            (4, "damage~{}", false),
            (4, "!damage~{}", true),
            (5, "damage~{durability:243}", true),
            (5, "damage~{damage:{min:5,max:10},durability:{min:240,max:245}}", true),
            (5, "damage~{damage:{min:5,max:10},durability:{min:244}}", false),
            (6, "damage~{durability:90}", true),
            (6, "damage~{damage:10,durability:90}", true),
            (7, "damage~{}", false),
            (7, "!damage~{}", true),
            (8, "damage~{durability:-3}", true),
            (8, "damage~{damage:3,durability:{max:-1}}", true),
        ] {
            let command = format!("execute if items block 4 200 4 container.{slot} *[{term}]");
            if game.run_command(lp, &command) != expected {
                failed.push(format!("{command} expected {expected}"));
            }
        }
        for (slot, predicate, expected) in [
            (0, json!({"components": {"minecraft:max_stack_size": 16}}), true),
            (0, json!({"components": {"max_stack_size": 17}}), false),
            (1, json!({"components": {"minecraft:max_stack_size": 17}}), true),
            (1, json!({"components": {"minecraft:max_stack_size": 16}}), false),
            (2, json!({"components": {"minecraft:max_stack_size": 16}}), false),
            (3, json!({"components": {"minecraft:damage": 0, "minecraft:max_stack_size": 1}}), true),
            (3, json!({"predicates": {"minecraft:damage": {"damage": 0}}}), true),
            (4, json!({"predicates": {"minecraft:damage": {"damage": 0}}}), false),
        ] {
            let stack = slots[slot].as_ref().unwrap();
            if game.loot_item_filter(lp, &predicate, stack) != expected {
                failed.push(format!("predicate slot{slot} {predicate}"));
            }
        }
        // A mob's equipment view carries the stack it holds.
        assert!(game.run_command(lp, "summon minecraft:pig 8.5 200 8.5 {NoAI:1b,NoGravity:1b,equipment:{mainhand:{id:\"minecraft:ender_pearl\",count:1,components:{\"minecraft:max_stack_size\":17}}}}"));
        let id = lp.common.lv.store.iter_live_bases().next().expect("summoned pig").1.id.get();
        let view = game.entity_view_of(lp, Target::Mob(id));
        for (size, expected) in [(17, true), (16, false)] {
            let condition = json!({"type": "minecraft:entity_properties", "entity": "this",
                "predicate": {"minecraft:equipment": {"mainhand": {
                    "components": {"minecraft:max_stack_size": size}}}}});
            if game.conditions_hold(lp, &condition, Some(&view), [8.5, 200.0, 8.5]) != expected {
                failed.push(format!("mob equipment max_stack_size={size}"));
            }
        }
        // Both damage tests and the count read the held stack.
        assert!(game.run_command(lp, "summon minecraft:zombie 12.5 200 12.5 {NoAI:1b,NoGravity:1b,equipment:{mainhand:{id:\"minecraft:iron_sword\",count:1,components:{\"minecraft:damage\":7}},offhand:{id:\"minecraft:stick\",count:3}}}"));
        let id = lp.common.lv.store.iter_live_bases().map(|(_, base)| base.id.get()).max().expect("summoned zombie");
        let view = game.entity_view_of(lp, Target::Mob(id));
        for (hand, test, expected) in [
            ("mainhand", json!({"components": {"minecraft:damage": 7}}), true),
            ("mainhand", json!({"predicates": {"minecraft:damage": {"damage": 7}}}), true),
            ("mainhand", json!({"predicates": {"minecraft:damage": {"damage": 0}}}), false),
            ("mainhand", json!({"predicates": {"minecraft:damage": {"durability": 243}}}), true),
            ("mainhand", json!({"predicates": {"minecraft:damage": {"durability": 250}}}), false),
            ("offhand", json!({"count": 3}), true),
            ("offhand", json!({"count": 1}), false),
        ] {
            let condition = json!({"type": "minecraft:entity_properties", "entity": "this",
                "predicate": {"minecraft:equipment": {hand: test}}});
            if game.conditions_hold(lp, &condition, Some(&view), [12.5, 200.0, 12.5]) != expected {
                failed.push(format!("mob equipment {hand} {test}"));
            }
        }
        // Vanilla's Voluntary Exile head test still takes the raid captain's banner.
        let captain = json!({"items": "minecraft:white_banner", "components": {
            "minecraft:item_name": {"translate": "block.minecraft.ominous_banner"}}});
        if !game.loot_item_filter(lp, &captain, &sunrise_sim::mobs::raider::ominous_banner())
            || game.loot_item_filter(lp, &captain, &sunrise_items::items::ItemStack::new("minecraft:white_banner", 1))
        {
            failed.push("ominous banner item_name".into());
        }
        assert!(failed.is_empty(), "prototype component mismatches: {failed:#?}");
    });
}
