//! What a server mod reads beyond a command's arguments (NeoForge's
//! `ICommandSourceStackExtension`): where the command executes, a player's game profile and a
//! loaded advancement.
use crate::game::ServerGame;
use mod_api::{
    AdvancementDisplay, AdvancementFrame, AdvancementInfo, AdvancementRewards, CommandArgument,
    CommandInvocation, GameProfile, Identifier, PlayerRef,
};
use sunrise_gameplay_common::game::api_values::TryIntoApi;
use sunrise_sim::advancements::{Advancement, Frame};

impl ServerGame<'_> {
    /// A parsed native command with the level, position and rotation it executes at (after
    /// `execute in/at/positioned/rotated/facing`, or the console's overworld spawn corner) and
    /// the entity it executes as (after `execute as/on`). The entity is the leaf source's own:
    /// one that no longer resolves is None, never the player in place.
    pub(in crate::game) fn native_invocation(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        literals: Vec<String>,
        arguments: Vec<CommandArgument>,
    ) -> CommandInvocation {
        let invocation = CommandInvocation::new(
            literals,
            arguments,
            self.native_level_key(lp),
            self.source_position(lp),
            self.source_rotation(lp),
        );
        let Some(target) = self.source_entity(lp) else {
            return invocation;
        };
        if let Some(player) = self.native_command_player_target(lp, target) {
            return match self.server_player_body(lp, player) {
                Some(body) => invocation.with_player(body),
                None => invocation,
            };
        }
        match self.native_command_entity_target(lp, target) {
            Some(entity) => invocation.with_entity(entity),
            None => invocation,
        }
    }

    /// `ServerPlayer.getGameProfile`: the name `player_name` reads, and the properties the
    /// player logged in with. None for a stale or unavailable player.
    pub(in crate::game) fn player_profile<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<GameProfile<'a>> {
        let name = self.player_name(lp, player)?;
        let properties = self
            .online_player_record(lp, player)
            .map(|guest| guest.properties.as_slice())
            .unwrap_or_default();
        Some(mod_api::__private::game::game_profile(
            player.uuid(),
            name,
            properties,
        ))
    }

    /// `ServerAdvancementManager.get(id)` over the loaded tree, read once on first use and
    /// replaced by `/reload`.
    pub(in crate::game) fn advancement(&mut self, id: &Identifier) -> Option<AdvancementInfo> {
        let tree = self.advancement_tree();
        let advancement = &tree.list[*tree.by_id.get(&id.to_string())?];
        let loot = self.reward_loot_tables(&advancement.rewards);
        advancement_info(advancement, &loot)
    }
}

/// A loaded advancement as the API's snapshot, with `loot` the reward tables its grant rolls.
/// None when its id, parent, texts, icon or rewards don't cross, which a tree built from valid
/// files never holds.
fn advancement_info(advancement: &Advancement, loot: &[String]) -> Option<AdvancementInfo> {
    let display = match &advancement.display {
        Some(d) => Some(AdvancementDisplay::new(
            sunrise_game_data::scoreboard::comp_text(&d.title)
                .try_into_api()
                .ok()?,
            sunrise_game_data::scoreboard::comp_text(&d.description)
                .try_into_api()
                .ok()?,
            d.icon.try_into_api().ok()?,
            match d.frame {
                Frame::Task => AdvancementFrame::Task,
                Frame::Goal => AdvancementFrame::Goal,
                Frame::Challenge => AdvancementFrame::Challenge,
            },
            d.show_toast,
            d.announce,
            d.hidden,
        )),
        None => None,
    };
    let parent = match &advancement.parent {
        Some(parent) => Some(Identifier::parse(parent).ok()?),
        None => None,
    };
    let ids = |names: &[String]| -> Option<Vec<Identifier>> {
        names
            .iter()
            .map(|name| Identifier::parse(name).ok())
            .collect()
    };
    let rewards = &advancement.rewards;
    let function = match &rewards.function {
        Some(function) => Some(Identifier::parse(function).ok()?),
        None => None,
    };
    let rewards = AdvancementRewards::new(
        rewards.experience,
        ids(loot)?,
        ids(&rewards.recipes)?,
        function,
    );
    Some(
        AdvancementInfo::new(
            Identifier::parse(&advancement.id).ok()?,
            parent,
            display,
            advancement
                .criteria
                .iter()
                .map(|c| c.name.clone())
                .collect(),
            advancement.requirements.clone(),
        )
        .with_rewards(rewards),
    )
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
mod tests {
    use sunrise_gameplay_common::game::server_side::native_command_reads::tests::mine_stone;

    use super::*;
    #[cfg(test)]
    #[test]
    fn a_loaded_advancement_crosses_with_its_parent_frame_icon_and_criteria() {
        sunrise_gameplay_common::game::api_values::install_parts(&[]).unwrap();
        mod_api::__private::resolve_items(["minecraft:wooden_pickaxe"]).unwrap();
        let info = advancement_info(&mine_stone(), &[]).unwrap();
        assert_eq!(
            info.id,
            Identifier::parse("minecraft:story/mine_stone").unwrap()
        );
        assert_eq!(
            info.parent,
            Some(Identifier::parse("minecraft:story/root").unwrap())
        );
        assert_eq!(info.criteria, ["get_stone", "get_cobbled_deepslate"]);
        assert_eq!(
            info.requirements,
            vec![vec![
                "get_stone".to_owned(),
                "get_cobbled_deepslate".to_owned()
            ]]
        );
        let display = info.display.unwrap();
        assert_eq!(display.frame, AdvancementFrame::Task);
        assert_eq!(
            display.icon.item(),
            mod_api::__private::item_key("minecraft:wooden_pickaxe").unwrap()
        );
        let components = display
            .icon
            .components()
            .expect("the icon keeps its components");
        assert!(
            components
                .as_nbt()
                .keys()
                .any(|key| key.to_string_lossy() == "minecraft:enchantment_glint_override"),
            "{components:?}"
        );
    }

    /// #7323: an advancement's rewards cross as `Advancement.rewards()` holds them: experience,
    /// the recipes it names, the function, and the loot tables the grant rolls (a `#tag` entry
    /// resolved by the caller, here to two tables in order). A definition with no rewards reads
    /// as the default.
    #[test]
    fn an_advancements_rewards_cross_with_its_definition() {
        sunrise_gameplay_common::game::api_values::install_parts(&[]).unwrap();
        mod_api::__private::resolve_items(["minecraft:wooden_pickaxe"]).unwrap();
        let mut advancement = mine_stone();
        advancement.rewards.experience = 7;
        advancement.rewards.recipes = vec!["minecraft:bread".into()];
        advancement.rewards.function = Some("mymod:reward".into());
        advancement.rewards.loot = vec!["#mymod:prizes".into()];
        let resolved = [
            "mymod:gold".to_owned(),
            "minecraft:chests/simple_dungeon".to_owned(),
        ];
        let id = |name: &str| Identifier::parse(name).unwrap();
        let info = advancement_info(&advancement, &resolved).unwrap();
        assert_eq!(
            info.rewards,
            AdvancementRewards::new(
                7,
                vec![id("mymod:gold"), id("minecraft:chests/simple_dungeon")],
                vec![id("minecraft:bread")],
                Some(id("mymod:reward")),
            )
        );
        let plain = advancement_info(&mine_stone(), &[]).unwrap();
        assert_eq!(plain.rewards, AdvancementRewards::default());
    }

    /// #7323: `ServerGame::advancement` reads the tree in place. A reward's `#tag` entry reads as
    /// the tables the server's loot registry binds to it, in their order, between the plain
    /// tables around it; a tag the registry does not bind reads as no tables; an advancement the
    /// tree lacks, in another namespace or not, reads as `None`.
    #[test]
    #[ignore = "daily"]
    fn the_advancement_read_resolves_reward_loot_tags_and_refuses_unknown_ids() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
        use std::sync::Arc;
        use sunrise_sim::advancements::Tree;
        use sunrise_world::loot::{LootData, PackOverlay};

        if run_fresh_cases(
            concat!(
                module_path!(),
                "::the_advancement_read_resolves_reward_loot_tags_and_refuses_unknown_ids"
            )
            .split_once("::")
            .unwrap()
            .1,
            "SUNRISE_ADVANCEMENT_READ_CHILD",
            &["read"],
        ) {
            return;
        }
        let id = |name: &str| Identifier::parse(name).unwrap();
        with_game(|game| {
            let table = br#"{"pools":[]}"#.to_vec();
            let files = [
                ("loot_table/test:direct".into(), vec![table.clone()]),
                ("loot_table/test:gold".into(), vec![table.clone()]),
                ("loot_table/test:silver".into(), vec![table]),
                (
                    "tags/test:loot_table/prizes".into(),
                    vec![br#"{"values":["test:silver","test:gold"]}"#.to_vec()],
                ),
            ];
            let tags = crate::game::server_side::world_entry_server::bind_tag_generation(
                game.res.items(),
                &game.health_resources.damage,
                &game.res.behaviours().table,
            )
            .unwrap();
            let loot = LootData::load(
                &game.options.resources,
                &PackOverlay::new(&files),
                game.res.item_defaults(),
                |_| {},
                &crate::game::loot_facts::generation_sources(&tags, game.res.items()),
            )
            .unwrap();
            game.server.server_loot.0.set(Some(Arc::new(loot)));
            let mut advancement = mine_stone();
            advancement.rewards.loot = vec![
                "test:direct".into(),
                "#test:prizes".into(),
                "#test:unbound".into(),
            ];
            let mut tree = Tree::default();
            tree.by_id.insert(advancement.id.clone(), 0);
            tree.list.push(advancement);
            game.common.adv.tree = Arc::new(tree);

            let info = game.advancement(&id("minecraft:story/mine_stone")).unwrap();
            assert_eq!(
                info.rewards.loot,
                [id("test:direct"), id("test:silver"), id("test:gold")]
            );
            for unknown in ["minecraft:story/no_such", "mymod:story/mine_stone"] {
                assert!(game.advancement(&id(unknown)).is_none(), "{unknown}");
            }
        });
    }
}
