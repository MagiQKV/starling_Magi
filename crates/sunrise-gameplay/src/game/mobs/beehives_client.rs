use crate::game::server_side::beehives::GameHive;
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use sunrise_core::nbt::Tag;
use sunrise_core::random::LevelRandom;
use sunrise_sim::{
    beehive::HiveHost,
    mobs::{Mob, MobSyncedWork, bee},
    store::{
        base::{EntityBase, RemovalReason},
        cold::ColdBase,
    },
};

impl HiveHost for GameHive<'_, '_> {
    type Random = LevelRandom;
    fn random(&mut self) -> &mut Self::Random {
        self.lp.common.lv.world.random.get_mut()
    }
    fn bees_stay_in_hive(&self, _at: [i32; 3]) -> bool {
        if let Some(stay) = self.stay.get() {
            return stay;
        }
        let view = crate::game::server_side::ServerAtRef {
            g: &*self.game,
            lp: &*self.lp,
        };
        let stay = bee::bees_stay_in_hive(&view.mob_world_base(&[]));
        self.stay.set(Some(stay));
        stay
    }
    fn blocked(&self, at: [i32; 3]) -> bool {
        let view = crate::game::server_side::ServerAtRef {
            g: &*self.game,
            lp: &*self.lp,
        };
        !view
            .mob_world_base(&[])
            .block_collision_boxes(at[0], at[1], at[2])
            .is_empty()
    }
    fn set_honey_level(&mut self, at: [i32; 3], level: i32) {
        let state = self.lp.common.lv.world.block(at[0], at[1], at[2]);
        if let Some(state) = self.game.hive_with_honey(state, level) {
            let _ = self.game.level_set(&mut *self.lp, at, state);
        }
    }
    fn load(&mut self, tag: &Tag) -> Option<(EntityBase, Mob, MobSyncedWork)> {
        let kind = sunrise_sim::entity_nbt::kind(tag)?;
        if !self.game.items().entity_type_tags.has_flag(
            &kind,
            sunrise_items::items::EntityTypeTags::BEEHIVE_INHABITORS,
        ) {
            return None;
        }
        let id = self.game.load_mob(&mut *self.lp, tag.clone(), None)?;
        let key = self.game.mob_key_by_id(&*self.lp, id)?;
        let base = *self.lp.common.lv.store.base(key)?;
        let synced = lend_mob_synced(&self.lp.common.lv.store, key)?;
        self.game
            .edit_server(&mut *self.lp)
            .remove(key, RemovalReason::Discarded);
        let mob = self.lp.common.lv.bodies.mobs.remove(key)?;
        Some((base, mob, synced))
    }
    fn add(&mut self, base: EntityBase, m: Mob, synced: MobSyncedWork) -> bool {
        let key =
            self.game
                .admit_new_mob_with_synced(&mut *self.lp, base, ColdBase::new(), m, &synced);
        self.game.lan_add_joined(&mut *self.lp, key);
        true
    }
    fn sound(&mut self, name: &'static str, at: [f64; 3]) {
        self.game
            .server_play_sound(&format!("minecraft:{name}"), at, 1.0, 1.0);
    }
    fn set_changed(&mut self, at: [i32; 3]) {
        self.lp
            .common
            .lv
            .world
            .modified
            .insert((at[0] >> 4, at[2] >> 4));
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;
use sunrise_gameplay_common::game::tables::GameItems as _;
