//! `OminousItemSpawner`: the item an ominous trial spawner drops on its
//! fight. It floats, growing and turning (`OminousItemSpawnerRenderer`), for
//! 60 to 120 ticks, then falls as an item or is fired straight down as a
//! projectile (`spawnItem`). Saved with its chunk's entities (persist.rs).
use crate::game::ServerGame;
use crate::game::server_side::entity_io::capture_unknown_on_load;
use crate::game::server_side::lan_entities::commit_next_entity_id;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_gameplay_common::game::ominous_item_spawner_common::OminousItemSpawner;
use sunrise_items::items::ItemStack;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
    classes_generated::OminousItemSpawnerC,
    cold::ColdBase,
    key::EntityKey,
    synced::family_slots::FamilySynced,
};

/// Top-level keys an `OminousItemSpawner` owns on load beyond the shared base keys.
const OMINOUS_SPAWNER_KEYS: &[&str] = &[
    "item",
    "spawn_item_after_ticks",
    "invulnerable_time",
    "Team",
];

/// `TICKS_BEFORE_ABOUT_TO_SPAWN_SOUND`.
pub(in crate::game) const ABOUT_TO_SPAWN: i64 = 36;
/// `ProjectileItem.DispenseConfig` of the items fired down: power,
/// uncertainty and `overrideDispenseEvent`; None for items that just fall.
pub(in crate::game::server_side) fn projectile(item: &str) -> Option<(f32, f32, Option<i32>)> {
    Some(match item {
        "minecraft:fire_charge" => (1.0, 6.666_666_5, Some(1018)),
        "minecraft:wind_charge" => (1.0, 6.666_666_5, Some(1051)),
        "minecraft:firework_rocket" => (0.5, 1.0, Some(1004)),
        "minecraft:experience_bottle"
        | "minecraft:splash_potion"
        | "minecraft:lingering_potion" => (1.375, 3.0, None),
        "minecraft:arrow"
        | "minecraft:spectral_arrow"
        | "minecraft:tipped_arrow"
        | "minecraft:snowball"
        | "minecraft:egg"
        | "minecraft:blue_egg"
        | "minecraft:brown_egg" => (1.1, 6.0, None),
        _ => return None,
    })
}

pub(in crate::game::server_side) fn block(p: [f64; 3]) -> [i32; 3] {
    p.map(|v| v.floor() as i32)
}

/// `OminousItemSpawner`'s 0.25 x 0.25 box at `at`.
fn spawner_bounds(at: Vec3) -> Aabb {
    Aabb::new(
        Vec3::new(at.x - 0.125, at.y, at.z - 0.125),
        Vec3::new(at.x + 0.125, at.y + 0.25, at.z + 0.125),
    )
}

impl ServerGame<'_> {
    /// `OminousItemSpawner.create` added at `position`.
    pub fn add_ominous_item_spawner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        item: ItemStack,
        position: [f64; 3],
        delay: i32,
    ) {
        let id = self.take_entity_id();
        let uuid = sunrise_sim::save::random_uuid();
        let body = OminousItemSpawner {
            attachment_lifetime: Default::default(),
            item,
            spawn_item_after: i64::from(delay),
            tick_count: 0,
            uuid,
            raw: None,
        };
        self.spawn_ominous_spawner(lp, (id, uuid), position, body);
    }
    /// A saved spawner, as `readAdditionalSaveData` leaves it: its tick
    /// count starts again from 0.
    pub fn load_ominous_item_spawner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut tag: sunrise_core::nbt::Tag,
    ) {
        let Some((item, at, spawn_item_after)) =
            sunrise_sim::entity_nbt::ominous_item_spawner_from_nbt(&tag)
        else {
            return;
        };
        let id = commit_next_entity_id(&mut self.server.next_entity);
        let saved = sunrise_sim::entity_nbt::uuid(&tag);
        let uuid = saved.unwrap_or_else(sunrise_sim::save::random_uuid);
        // Its saved UUID and the attachments saved under it (#7398).
        self.remember_uuid(lp, id, Some(uuid), &tag);
        // Entity.load's `setYRot`, `setXRot`, and `setRot`; the save writes the rotation back from this tag.
        let rotation = sunrise_sim::entity_nbt::loaded_rotation(&tag);
        if let sunrise_core::nbt::Tag::Compound(map) = &mut tag {
            map.insert("Rotation".into(), sunrise_sim::save::floats(&rotation));
        }
        let fire_ticks = sunrise_sim::entity_nbt::fire_ticks_from_nbt(&tag);
        let has_visual_fire = sunrise_sim::entity_nbt::flag(&tag, "HasVisualFire");
        let mut cold = ColdBase::new();
        capture_unknown_on_load(&tag, OMINOUS_SPAWNER_KEYS, &mut cold);
        let body = OminousItemSpawner {
            attachment_lifetime: Default::default(),
            item,
            spawn_item_after,
            tick_count: 0,
            uuid,
            raw: Some(Box::new(tag)),
        };
        let Some(key) =
            self.spawn_ominous_spawner_with_cold(lp, (id, uuid), [at.x, at.y, at.z], body, cold)
        else {
            return;
        };
        let mut edit = self.edit_server(lp);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_rotation(rotation[0], rotation[1]);
            actor.set_fire_ticks(fire_ticks);
            actor.flags_mut().set(
                sunrise_sim::store::base::BaseFlags::HAS_VISUAL_FIRE,
                has_visual_fire,
            );
        }
    }
    /// Files `body` in the store and the spawner column as entity `id` at `at`.
    fn spawn_ominous_spawner(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: (u32, [i32; 4]),
        at: [f64; 3],
        body: OminousItemSpawner,
    ) -> Option<EntityKey> {
        let key = self.spawn_ominous_spawner_with_cold(lp, entity, at, body, ColdBase::new())?;
        self.lan_add_joined(lp, key);
        Some(key)
    }
    /// `spawn_ominous_spawner` keeping the unknown saved keys a loaded spawner carried in `cold`.
    fn spawn_ominous_spawner_with_cold(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        (id, uuid): (u32, [i32; 4]),
        at: [f64; 3],
        body: OminousItemSpawner,
        cold: ColdBase,
    ) -> Option<EntityKey> {
        let entity_id = mod_api::EntityId::new(id)?;
        let position = Vec3::new(at[0], at[1], at[2]);
        let mut base = EntityBase::new(
            entity_id,
            mod_api::__private::entity_types::OMINOUS_ITEM_SPAWNER,
            uuid,
            position,
            DEFAULT_MAX_AIR,
        );
        crate::game::server_side::entity_io::set_constructed_no_physics(&mut base);
        let mut edit = self.edit_server_tx(lp);
        let key = edit
            .spawn(base, cold, spawner_bounds(position), true)
            .ok()?;
        edit.commit()?;
        let stack = (&*body.item.item != "minecraft:air").then(|| body.item.clone());
        let assign = self.display_item_assign(&stack);
        lp.common.lv.bodies.ominous_spawners.insert(key, body);
        self.with_synced(lp, key, |s, _| {
            if let Some(mut view) = FamilySynced::<_, OminousItemSpawnerC>::of(s) {
                let _ = view.assign(OminousItemSpawnerC::DATA_ITEM, assign);
            }
        });
        self.sync_family_slots(lp, key);
        self.native_joins_flush(lp, false, 0);
        Some(key)
    }
    /// `Entity.discard` of the spawner `key`: out of the store and its column, its tables forgotten.
    fn remove_spawner_key(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return;
        };
        let id = base.id.get();
        crate::game::record_departure!(
            lp.common.lv.dim(),
            id,
            "minecraft:ominous_item_spawner",
            Some("discarded")
        );
        self.edit_server(lp).remove(key, RemovalReason::Discarded);
        lp.common.lv.bodies.ominous_spawners.remove(key);
        self.forget_finished_spawner(lp, id);
        self.native_entity_left(lp, id);
    }

    /// `OminousItemSpawner.tick` for the spawner `key`: `baseTick`'s fire, `commonTick`'s count, `tickServer` (the warning sound, then the item).
    pub fn tick_ominous_spawner_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> sunrise_game_data::Result<()> {
        self.burn_down_inert(lp, key);
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return Ok(());
        };
        let p = base.position();
        let position = [p.x, p.y, p.z];
        let Some(s) = lp.common.lv.bodies.ominous_spawners.get_mut(key) else {
            return Ok(());
        };
        s.tick_count += 1;
        let (count, after) = (s.tick_count, s.spawn_item_after);
        if count == after - ABOUT_TO_SPAWN {
            let center = block(position).map(|v| f64::from(v) + 0.5);
            self.server_play_sound_on(
                6,
                "minecraft:block.trial_spawner.about_to_spawn_item",
                center,
                1.0,
                1.0,
            );
        }
        if count >= after {
            let Some(item) = lp
                .common
                .lv
                .bodies
                .ominous_spawners
                .get(key)
                .map(|s| s.item.clone())
            else {
                return Ok(());
            };
            self.spawn_ominous_item(lp, &item, position);
            self.remove_spawner_key(lp, key);
        }
        Ok(())
    }
    /// `spawnItem`: a projectile shot down, or an item entity; level event
    /// 3021 and the entity_place game event.
    pub(in crate::game::server_side) fn spawn_ominous_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        item: &ItemStack,
        p: [f64; 3],
    ) {
        // An empty item spawns nothing, and no event marks it.
        if &*item.item == "minecraft:air" {
            return;
        }
        let at = block(p);
        match projectile(&item.item) {
            Some((power, uncertainty, event)) => {
                if let Some(event) = event {
                    self.server_level_event_at(lp, event, at, 0);
                }
                let from = Vec3::new(p[0], p[1], p[2]);
                self.shoot_projectile_item(lp, from, [0.0, -1.0, 0.0], item, power, uncertainty);
            }
            None => {
                self.spawn_item_own(lp, item.clone(), p, 0);
            }
        }
        self.server_level_event_at(lp, 3021, at, 1);
        self.post_block_game_event(lp, "minecraft:entity_place", at, None, None);
    }
}
