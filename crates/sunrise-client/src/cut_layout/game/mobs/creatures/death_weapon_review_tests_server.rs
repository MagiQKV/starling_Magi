use super::tests::WeaponProbe;
use std::sync::{Arc, Mutex};
use sunrise_core::fast_hash::{FxHashMap, FxHashSet};
use sunrise_core::identifier::Identifier;
use sunrise_gameplay_common::game::TryIntoApi;
use sunrise_items::items::{ItemStack, Items};
use sunrise_world::loot::{bind::GenerationSources, bind::LootRegistry, kinds::RegistryKind};
use sunrise_world::rows::{RegistryRows, RowRegistry};

struct LootSources {
    rows: [FxHashMap<String, u32>; 4], // LOOKUP
    block_tags: FxHashSet<String>,     // LOOKUP
}

impl LootSources {
    fn of(items: &Items) -> Self {
        let ordered = |ids: Vec<&str>| {
            ids.into_iter()
                .enumerate()
                .map(|(row, id)| (id.to_owned(), row as u32))
                .collect::<FxHashMap<_, _>>()
        };
        let mut blocks: Vec<&str> = items.block_items.keys().map(String::as_str).collect();
        blocks.sort_unstable();
        let mut damage: Vec<&str> = items
            .damage_type_tag_order
            .values()
            .flatten()
            .map(String::as_str)
            .collect();
        damage.sort_unstable();
        damage.dedup();
        let entities = items.entity_type_tags.registry_source();
        let rows = [
            ordered(entities.ids.iter().map(Identifier::as_str).collect()),
            ordered(damage),
            ordered(blocks),
            ordered(items.registry_order.iter().map(|id| &**id).collect()),
        ];
        Self {
            rows,
            block_tags: items.block_tags.keys().cloned().collect(), // ORDER-FREE: collected into a lookup set
        }
    }
}

impl RegistryRows for LootSources {
    fn row(&self, registry: RowRegistry, id: &Identifier) -> Option<u32> {
        self.rows
            .get(usize::from(registry.0))?
            .get(id.as_str())
            .copied()
    }

    fn has_tag(&self, _registry: RowRegistry, _tag: &Identifier, _row: u32) -> bool {
        false
    }
}

impl GenerationSources for LootSources {
    fn rows(&self) -> &dyn RegistryRows {
        self
    }

    fn has_entry(&self, _registry: RegistryKind, _id: &Identifier) -> bool {
        true
    }

    fn has_tag(&self, _registry: RegistryKind, _tag: &Identifier) -> bool {
        true
    }

    fn has_row_tag(&self, registry: RowRegistry, tag: &Identifier) -> bool {
        registry == RowRegistry::BLOCK && self.block_tags.contains(tag.as_str())
    }

    fn has_param_set(&self, _id: &Identifier) -> bool {
        false
    }

    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}

pub(crate) fn fixture_with_source(
    expected: Option<ItemStack>,
    expected_source: Option<(&'static str, i32)>,
    run: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) {
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        let scratch = tempfile::tempdir().unwrap();
        game.with_turn(|game, lp| {
            game.server.session.install_fixture_root(scratch.path());
            lp.lv.save.0 = Arc::new(sunrise_sim::save::SaveDir::new(
                scratch.path().join("save"),
                sunrise_sim::save::LevelShape::OVERWORLD,
                Some(Default::default()),
            ));
            game.build_registries();
            game.server.next_entity = 1000;
            let sources = LootSources::of(game.res.items());
            let loot = sunrise_world::loot::LootData::load(
                &game.options.resources,
                &Default::default(),
                game.res.item_defaults(),
                |_| {},
                &sources,
            )
            .unwrap();
            game.server.server_loot.0.set(Some(Arc::new(loot)));
        });
        let seen = Arc::new(Mutex::new(0));
        let mods = vec![mod_api::ModEntry::new(
            "review_weapon",
            Box::new(WeaponProbe {
                expected: expected.map(|stack| stack.try_into_api().unwrap()),
                expected_source,
                swap: None,
                seen: seen.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || run(game));
        assert_eq!(*seen.lock().unwrap(), 1);
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
