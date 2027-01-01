//! Shears and entity parts (NeoForge's `IShearable`, #3351): a player's shears and a dispenser's
//! ask the mob's entity parts first (`EntityPart::is_shearable`), and a part that says yes
//! shears it (`EntityPart::on_sheared`) in place of the species' own shearing.
use super::Hand;
use crate::game::server_side::trading::mob_body;
use mod_api::PlayerRef;
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_gameplay_common::game::{
    api_values::{TryIntoEngine, project_stack, stack_read_metadata},
    item_snapshot::ItemSnapshotGameExt1 as _,
    native_hooks::{is_shearable::GameHooks as _, on_sheared::GameHooks as _},
};
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    mobs::{Mob, Species, Who},
    store::{base::EntityBase, key::EntityKey},
};

/// The mob stored under `key` with its base, unless either is removed.
fn live_mob(
    lp: &crate::game::server_side::ServerTurn,
    key: EntityKey,
) -> Option<(&Mob, &EntityBase)> {
    mob_body(lp, key).filter(|(_, base)| !base.is_removed())
}

impl crate::game::ServerGame<'_> {
    /// `IShearable.isShearable` as live mob `key`'s entity parts answer it: the first part's slot and answer.
    pub(in crate::game) fn part_shearable(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        player: Option<PlayerRef>,
        shears: &ItemStack,
    ) -> Option<((usize, usize), bool)> {
        let (m, base) = mob_body(lp, key)?;
        let synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)?;
        if !synced.alive() {
            return None;
        }
        let (id, kind) = (base.id.get(), std::sync::Arc::clone(&m.kind));
        let kind = &kind.id;
        if !mod_api::__private::has_scoped_hook(mod_api::HookId::IsShearable)
            || !mod_api::__private::entity_part_hooked(
                mod_api::HookId::IsShearable,
                "is_shearable",
                kind,
            )
        {
            return None;
        }
        let entity = self.entity(lp, id)?;
        let metadata = stack_read_metadata(shears).ok()?;
        let project = |metadata| project_stack(shears, metadata).ok();
        let shears_view = mod_api::ItemStackView::resident(metadata, &project);
        let mut shearable = None;
        let slot =
            self.native_is_shearable(lp, entity, player, shears_view, &mut shearable, kind)?;
        shearable.map(|answer| (slot, answer))
    }

    /// `IShearable.onSheared` on mob `key`'s entity part `part`, then `spawnShearedDrop` for each drop it returns.
    pub(in crate::game) fn part_shear(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        part: (usize, usize),
        player: Option<PlayerRef>,
        shears: &ItemStack,
    ) -> Result<(), ()> {
        let Some((m, base)) = mob_body(lp, key) else {
            return Ok(());
        };
        let (id, at, kind) = (
            base.id.get(),
            base.position(),
            std::sync::Arc::clone(&m.kind),
        );
        let (Some(entity), Ok(metadata)) = (self.entity(lp, id), stack_read_metadata(shears))
        else {
            return Ok(());
        };
        let project = |metadata| project_stack(shears, metadata).ok();
        let shears_view = mod_api::ItemStackView::resident(metadata, &project);
        let boundary_items = self.stack_boundary_items();
        let mut drops = Vec::new();
        self.native_on_sheared(lp, entity, player, shears_view, &mut drops, part, &kind.id)
            .map_err(|_| ())?;
        // Invalid drops are skipped individually; the part's valid ones still fall.
        let accepted: Vec<ItemStack> = boundary_items.map_or_else(Vec::new, |items| {
            drops
                .iter()
                .filter_map(|drop| drop.try_into_engine(&*items).ok())
                .collect()
        });
        // The part may have moved or removed the mob: its drops fall where it is now.
        let at = live_mob(lp, key).map_or(at, |(_, base)| base.position());
        for stack in accepted {
            // `IShearable.spawnShearedDrop`: each species' own height, the push drawn only for an item that joined.
            let species = live_mob(lp, key)
                .map(|(m, _)| (m.species(), m.eye_height(), f64::from(m.height())));
            match species {
                Some((Species::SnowGolem, eye, _)) => {
                    self.spawn_at_location(lp, at, eye, stack);
                }
                Some((Species::Bogged, _, height)) => {
                    self.spawn_at_location(lp, at, height, stack);
                }
                Some((Species::Mooshroom, _, height)) => {
                    self.spawn_item_own(lp, stack, [at.x, at.y + height, at.z], 0);
                }
                _ => {
                    self.spawn_at_location(lp, at, 1.0, stack);
                    if species.is_none() {
                        continue;
                    }
                    let Some(item_key) = mod_api::EntityId::new(self.server.next_entity)
                        .and_then(|id| lp.common.lv.store.by_id(id))
                        .and_then(|occupant| occupant.entity_key())
                        .filter(|&item_key| lp.common.lv.bodies.items.contains(item_key))
                    else {
                        continue;
                    };
                    let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                        continue;
                    };
                    let r = &mut m.random;
                    let push = [
                        f64::from((r.next_float() - r.next_float()) * 0.1),
                        f64::from(r.next_float() * 0.05),
                        f64::from((r.next_float() - r.next_float()) * 0.1),
                    ];
                    self.edit_mob_velocity(lp, item_key, |v| {
                        Vec3::new(v.x + push[0], v.y + push[1], v.z + push[2])
                    });
                }
            }
        }
        Ok(())
    }

    /// `ShearsItem.interactLivingEntity` on mob `key`: `Some(consumed)` ends the interaction, none leaves it to the species.
    pub fn player_shear(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> Option<bool> {
        let shears = self.common.held(&lp.common).cloned()?;
        let player = self.native_acting_player(lp);
        let part = self.part_shearable(lp, key, player, &shears);
        if part.is_some_and(|(_, shearable)| !shearable) {
            return Some(false);
        }
        let (mob, base) = mob_body(lp, key)?;
        let synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)?;
        let (id, at) = (base.id.get(), base.position());
        let sheared = synced.species().and_then(|s| s.sheared()).unwrap_or(false);
        let shearable = part.is_some()
            || match mob.species() {
                Species::Sheep => !sheared && !mob.is_baby(),
                Species::Mooshroom => !mob.is_baby(),
                Species::SnowGolem | Species::Bogged => synced.alive() && !sheared,
                _ => false,
            };
        if shearable
            && let (Some(uuid), Some(name)) = (
                self.server.players.actor_uuid(),
                self.server.players.actor_name().map(str::to_owned),
            )
        {
            let mut cancel = false;
            let off_hand = self.common.hand == Hand::Off;
            self.native_player_shear_entity(lp, uuid, &name, id as i32, off_hand, &mut cancel);
            if cancel {
                return Some(true);
            }
            // The listener had the game: the mob and the same shears must still be there, else the click is spent.
            if live_mob(lp, key).is_none()
                || !Self::same_item_and_count(self.common.held(&lp.common), Some(&shears))
            {
                return Some(true);
            }
        }
        let (part, _) = part?;
        if self.part_shear(lp, key, part, player, &shears).is_err() {
            return Some(false);
        }
        let ctx = self.who_context(lp, Some(Who::Player), None);
        self.post_game_event(lp, "minecraft:shear", [at.x, at.y, at.z], ctx);
        self.damage_held_tool(lp);
        self.swing_arm(lp);
        Some(true)
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

#[cfg(test)]
use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;

    /// A cow that shears into one leather.
    struct LeatherCow;
    #[mod_api::sunrise_part]
    impl mod_api::EntityPart for LeatherCow {
        fn is_shearable(
            &self,
            _: mod_api::HostSide,
            event: &mut mod_api::IsShearableEvent<'_>,
        ) -> Option<bool> {
            assert!(event.player.is_none(), "a dispenser has no player");
            assert_eq!(event.shears.count(), 1);
            assert_eq!(event.shears.damage(), 7);
            Some(true)
        }
        fn on_sheared(&self, _: mod_api::HostSide, event: &mut mod_api::OnShearedEvent<'_>) {
            assert_eq!(event.shears.damage(), 7);
            let leather = mod_api::__private::item_key("minecraft:leather").unwrap();
            event
                .drops
                .push(mod_api::ItemStack::new(leather, 1).unwrap());
        }
    }
    /// A sheep that refuses the shears.
    struct WoollySheep;
    #[mod_api::sunrise_part]
    impl mod_api::EntityPart for WoollySheep {
        fn is_shearable(
            &self,
            _: mod_api::HostSide,
            _: &mut mod_api::IsShearableEvent<'_>,
        ) -> Option<bool> {
            Some(false)
        }
    }
    struct ShearMod;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ShearMod {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.entity_part("minecraft:cow", LeatherCow);
            r.entity_part("minecraft:sheep", WoollySheep);
        }
    }

    /// A dispenser's shears ask the mob's entity parts: a cow whose part says yes drops what
    /// the part returns, and a woolly sheep whose part says no keeps its wool.
    #[test]
    #[ignore = "daily"]
    fn entity_parts_decide_and_perform_a_dispensers_shearing() {
        use super::super::native_entity_refs::tests::{run_fresh_cases, with_game};
        if run_fresh_cases(
            "game::server_side::part_shearing::tests::entity_parts_decide_and_perform_a_dispensers_shearing",
            "SUNRISE_PART_SHEARING_CHILD",
            &["valid"],
        ) {
            return;
        }
        let entries = vec![mod_api::ModEntry::new("shearing", Box::new(ShearMod))];
        mod_platform::__private::install(entries.into());
        sunrise_gameplay_common::game::api_values::install_parts(&[mod_api::ModEntry::new(
            "shearing",
            Box::new(ShearMod),
        )])
        .unwrap();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.resolve_parts(lp).unwrap();
                crate::game::native_entity_refs::tests::fixture_resident_column(
                    &mut lp.common.lv.world,
                    (0, 0),
                );
                let mut add =
                    |lp: &mut crate::game::server_side::ServerTurn, kind: &str, x: i32| {
                        let at = [f64::from(x) + 0.5, 64.0, 0.5];
                        game.spawn_mob_raw(lp, kind, at, false).unwrap()
                    };
                add(lp, "minecraft:cow", 0);
                let sheep = add(lp, "minecraft:sheep", 4);

                let mut shears = ItemStack::new("minecraft:shears", 1);
                shears.damage = 7;
                assert!(
                    game.shear_entity(lp, (0, 64, 0), &shears).unwrap(),
                    "the cow is sheared"
                );
                let leather: Vec<_> = lp
                    .common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .filter(|(_, d)| &*d.stack.item == "minecraft:leather")
                    .map(|(_, d)| d.stack.count)
                    .collect();
                assert_eq!(leather, [1]);

                assert!(
                    !game.shear_entity(lp, (4, 64, 0), &shears).unwrap(),
                    "the sheep refuses"
                );
                let sheep_key = game.mob_key_by_id(lp, sheep).unwrap();
                let synced =
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, sheep_key).unwrap();
                assert!(!synced.species().and_then(|s| s.sheared()).unwrap_or(false));
                assert!(
                    !lp.common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .any(|(_, d)| d.stack.item.ends_with("_wool"))
                );
            });
        });
    }
}
