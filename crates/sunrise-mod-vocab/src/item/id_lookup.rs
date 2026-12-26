//! The item-ID mapping an item stack's NBT codec needs, without a game host.

use crate::{Identifier, ItemKey};

/// The two item registry reads [`ItemStack::to_nbt`](crate::ItemStack::to_nbt) and
/// [`ItemStack::from_nbt`](crate::ItemStack::from_nbt) need: an item's canonical id and its
/// process-local key.
///
/// A hook often lends a context that is not a [`Host`](crate::Host): a crafting recipe's
/// `dyn LoopContext` (`CraftingRecipeKind::assemble`) or `dyn CraftingRemainders` (`remaining_items`), a reload
/// listener's `dyn ReloadContext`, or a level view (`dyn LevelHost` and its sub-traits,
/// including the `&mut dyn LevelRandomHost` of `pre_remove_side_effects`). Besides the
/// blanket impl for every `Host`, only those `dyn` forms implement this trait, so a concrete
/// type that implements `LevelHost` or `LoopContext` without `Host` is passed as `&dyn …`
/// and goes straight to `to_nbt` or `from_nbt`.
///
/// Every context answers from the same load-owned item registry. The defaults below are
/// that table, and a host may override them with its own reads.
///
/// ```no_run
/// use mod_api::{Compound, ItemStack, LoopContext};
///
/// fn encode(context: &dyn LoopContext, stack: &ItemStack) -> Option<Compound> {
///     stack.to_nbt(context)
/// }
/// ```
pub trait ItemIdLookup {
    /// Resolve canonical item id `id` to its process-local key.
    /// None for an id the completed registry does not contain, or before it finishes loading.
    fn item_key_of(&self, id: &Identifier) -> Option<ItemKey> {
        crate::content::registry_keys::item_key_by_identifier(id)
    }
    /// Borrow the canonical id of `key`, including its namespace.
    /// None when neither the published item table nor the load's requested keys name the
    /// slot.
    fn item_id_of(&self, key: ItemKey) -> Option<&str> {
        crate::content::registry_keys::item_id(key)
    }
}

macro_rules! item_id_lookup_through_registry {
    ($($context:ty),+ $(,)?) => {
        $(impl ItemIdLookup for $context {})+
    };
}

// A second blanket impl would overlap the `Host` impl, so list each context object.
item_id_lookup_through_registry!(
    dyn crate::LoopContext + '_,
    dyn crate::CraftingRemainders + '_,
    dyn crate::ReloadContext + '_,
    dyn crate::LevelHost + '_,
    dyn crate::LevelRandomHost + '_,
    dyn crate::HitHost + '_,
    dyn crate::LevelTicksHost + '_,
    dyn crate::LevelWriteHost + '_,
);

impl<H: crate::Host + ?Sized> ItemIdLookup for H {
    fn item_key_of(&self, id: &Identifier) -> Option<ItemKey> {
        crate::prelude::ItemsHost::item_key(self, id)
    }
    fn item_id_of(&self, key: ItemKey) -> Option<&str> {
        crate::Host::backend(self)
            .map(crate::BackendRef::open)
            .and_then(|backend| backend.item_key_id(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ItemStack;
    use crate::testing::FakeHost;
    use sunrise_core::nbt::Tag;

    struct EmptyLoop;
    impl crate::LoopReader for EmptyLoop {
        fn registry(&self, _name: &str) -> Option<&[String]> {
            None
        }
        fn setting(&self, _mod_id: &str, _key: &str) -> Option<&str> {
            None
        }
    }

    struct EmptyLevel;
    impl crate::LevelHost for EmptyLevel {
        fn block_entity_data(&self, _entity: crate::BlockEntityRef) -> Option<crate::Compound> {
            None
        }
    }
    impl crate::LevelRandomHost for EmptyLevel {}

    #[test]
    fn item_stack_nbt_round_trips_through_host_loop_and_level_contexts() {
        let mut host = FakeHost::new();
        let gear = Identifier::parse("test:gear").unwrap();
        host.registries
            .resolve_items([Identifier::parse("minecraft:stone").unwrap(), gear.clone()])
            .unwrap();

        let mut stack =
            ItemStack::new(crate::__private::item_key_by_identifier(&gear).unwrap(), 3).unwrap();
        stack.set_damage(7);
        stack
            .set_components(
                [(
                    "minecraft:custom_data".into(),
                    Tag::compound([("mark", Tag::Int(7))]),
                )]
                .into(),
            )
            .unwrap();

        let loop_reader = EmptyLoop;
        let loop_context = crate::OwningLoop::new(crate::LoopSide::Server, &loop_reader, None);
        let mut level = EmptyLevel;

        let host_context: &dyn crate::Host = &host;
        let loop_context: &dyn crate::LoopContext = &loop_context;
        let level_context: &mut dyn crate::LevelRandomHost = &mut level;

        let encoded = stack.to_nbt(host_context).unwrap();
        assert_eq!(
            encoded.get(&sunrise_core::nbt::JavaString::from("id")),
            Some(&Tag::String("test:gear".into()))
        );
        assert_eq!(stack.to_nbt(loop_context), Some(encoded.clone()));
        assert_eq!(stack.to_nbt(level_context), Some(encoded.clone()));

        assert_eq!(
            ItemStack::from_nbt(host_context, &encoded),
            Some(stack.clone())
        );
        assert_eq!(
            ItemStack::from_nbt(loop_context, &encoded),
            Some(stack.clone())
        );
        assert_eq!(
            ItemStack::from_nbt(level_context, &encoded),
            Some(stack.clone())
        );

        let server_context: &mut dyn crate::ServerHost = &mut host;
        assert_eq!(stack.to_nbt(server_context), Some(encoded.clone()));
        assert_eq!(ItemStack::from_nbt(server_context, &encoded), Some(stack));
    }
}
