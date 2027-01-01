#![cfg(test)]
#[cfg(test)]
mod recipe_tests {
    use sunrise_gameplay_common::game::native_hooks::base::BaseGameExt1;
    #[test]
    #[ignore = "daily"]
    fn recipe_json_text_fields() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
            assert_eq!(
                game.recipe_ingredient(lp, "not json").unwrap_err(),
                mod_api::RecipeJsonError::InvalidJson
            );
            assert_eq!(
                game.recipe_result(lp, "{").unwrap_err(),
                mod_api::RecipeJsonError::InvalidJson
            );
            assert_eq!(
                game.recipe_result(lp, r#""iron_ingot""#)
                    .unwrap()
                    .unwrap()
                    .item
                    .as_ref(),
                "minecraft:iron_ingot"
            );
            let bare = game.recipe_ingredient(lp, r#""iron_ingot""#).unwrap().unwrap();
            assert_eq!(bare.order, ["minecraft:iron_ingot"]);
            let list = game
                .recipe_ingredient(lp, r#"["iron_ingot", "not_a_real_item", "gold_ingot"]"#)
                .unwrap()
                .unwrap();
            assert_eq!(list.order, ["minecraft:iron_ingot", "minecraft:gold_ingot"]);
            assert!(
                game.recipe_ingredient(lp, r#""not_a_real_item""#)
                    .unwrap()
                    .is_none()
            );
            assert!(
                game.recipe_ingredient(lp, r##""#minecraft:no_such_tag""##)
                    .unwrap()
                    .is_none()
            );
            let tag = game
                .recipe_ingredient(lp, r##""#minecraft:planks""##)
                .unwrap()
                .unwrap();
            assert!(tag.order.iter().any(|id| id == "minecraft:oak_planks"));
            assert!(
                game.recipe_result(lp, r#"{"id":"not_a_real_item"}"#)
                    .unwrap()
                    .is_none()
            );
            let stack = game.recipe_result(lp, r#"{"id":"iron_ingot","count":2,"components":{"minecraft:custom_data":{"answer":42}}}"#).unwrap().unwrap();
            assert_eq!(stack.item.as_ref(), "minecraft:iron_ingot");
            assert_eq!(stack.count, 2);
            assert_eq!(
                stack
                    .data()
                    .unwrap()
                    .other("minecraft:custom_data")
                    .unwrap()
                    .get("answer"),
                Some(&sunrise_core::nbt::Tag::Int(42))
            );
        });
        });
    }
}
