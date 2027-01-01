//! The chunk-unload sweep: rows leave with their chunks independently
//! of whether they wrote records to the world snapshot.
use super::*;
use sunrise_core::fast_hash::FxHashSet;
#[cfg(feature = "state-digest")]
use sunrise_sim::store::classes_generated::kind_spec;
use sunrise_sim::store::{
    base::{EntityBase, RemovalReason},
    column::SlotColumn,
    entity_store::EntityStore,
    family::Family,
    key::EntityKey,
    occupant::ServerOccupant,
};

#[derive(Clone, Copy)]
enum Forget {
    Entity,
    Transient,
}

#[cfg(feature = "state-digest")]
fn kind_id(kind: mod_api::EntityTypeKey) -> &'static str {
    kind_spec(kind).map_or("", |spec| spec.id)
}

fn leaving_keys<T>(
    store: &EntityStore<ServerOccupant>,
    column: &SlotColumn<T>,
    mut leaves: impl FnMut(&T, &EntityBase) -> bool,
) -> Vec<EntityKey> {
    column
        .iter()
        .filter_map(|(key, body)| {
            let base = store.base(key)?;
            leaves(body, base).then_some(key)
        })
        .collect()
}

impl crate::game::ServerGame<'_> {
    /// Remove entities with the chunks in `keys`, except for a family's
    /// normal exceptions (such as a boat the player is riding).
    pub(super) fn unload_removed_entities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: &HashSet<(i32, i32)>,
    ) {
        let gone = |p: Vec3| keys.contains(&chunk_of(p));
        let mut removed: Vec<u32> = Vec::new();
        let riding = self.server_acting_vehicle_id(lp);
        // LOOKUP
        let ridden_roots: FxHashSet<_> = self
            .server
            .lan
            .iter()
            .flat_map(|host| host.hub.guests.iter())
            .filter(|guest| guest.placed && guest.dimension == lp.common.lv.dim().id())
            .filter_map(|guest| self.server_player_vehicle_id(lp, guest.player))
            .chain(riding)
            .filter_map(|vehicle| self.riding_root(lp, vehicle))
            .collect();
        // Resolve every passenger before any family is removed, so the real
        // root's chunk controls the whole tree even across storage families.
        let leaves = |id, at, mount: Option<u32>| {
            let Some(root) = mount.and_then(|vehicle| self.riding_root(lp, vehicle)) else {
                return !ridden_roots.contains(&id) && gone(at);
            };
            let root_at = object_memory::key_of_id(lp, root)
                .and_then(|key| lp.common.lv.store.base(key))
                .map_or(at, EntityBase::position);
            !ridden_roots.contains(&root) && gone(root_at)
        };
        let mut leaving: FxHashSet<u32> = FxHashSet::default(); // LOOKUP
        {
            let lv = &lp.common.lv;
            let mobs = lv.bodies.mobs.iter().map(|(key, _)| key);
            let rows = lv.bodies.general.iter().map(|(key, _)| key);
            for key in mobs.chain(rows) {
                if let Some(base) = lv.store.base(key)
                    && leaves(
                        base.id.get(),
                        base.position(),
                        self.vehicle_of(lp, base.id.get()),
                    )
                {
                    leaving.insert(base.id.get());
                }
            }
        }
        let held = |base: &EntityBase| ridden_roots.contains(&base.id.get());
        let at = |base: &EntityBase| base.position();
        let lv = &lp.common.lv;
        let boats = leaving_keys(&lv.store, &lv.bodies.boats, |_, b| gone(at(b)) && !held(b));
        let crystals = leaving_keys(&lv.store, &lv.bodies.crystals, |_, b| gone(at(b)));
        let spawners = leaving_keys(&lv.store, &lv.bodies.ominous_spawners, |_, b| gone(at(b)));
        let dragons = leaving_keys(&lv.store, &lv.bodies.dragons, |_, b| gone(at(b)));
        let carts = leaving_keys(&lv.store, &lv.bodies.carts, |_, b| gone(at(b)) && !held(b));
        let fangs = leaving_keys(&lv.store, &lv.bodies.fangs, |_, b| gone(at(b)));
        let others = leaving_keys(&lv.store, &lv.bodies.others, |_, b| gone(at(b)) && !held(b));
        let eyes = leaving_keys(&lv.store, &lv.bodies.eyes, |_, b| gone(at(b)) && !held(b));
        let stands = leaving_keys(&lv.store, &lv.bodies.armor_stands, |_, b| {
            gone(at(b)) && !held(b)
        });
        let frames = leaving_keys(&lv.store, &lv.bodies.item_frames, |f, _| {
            let (lo, hi) = f.bounds();
            gone(Vec3::new(
                (lo[0] + hi[0]) / 2.0,
                (lo[1] + hi[1]) / 2.0,
                (lo[2] + hi[2]) / 2.0,
            ))
        });
        let paintings = leaving_keys(&lv.store, &lv.bodies.paintings, |p, _| {
            gone(painting_center(p))
        });
        let cushions = leaving_keys(&lv.store, &lv.bodies.cushions, |_, b| gone(at(b)));
        // The potion clouds written above leave with their chunk; a
        // dragon's breath (no potion) was not written and stays.
        let clouds = leaving_keys(&lv.store, &lv.bodies.clouds, |c, b| {
            c.potion.is_some() && gone(at(b))
        });
        // Lightning bolts never save (`EntityType.noSave()`); drop them when their chunk unloads.
        let bolts = leaving_keys(&lv.store, &lv.bodies.bolts, |_, b| gone(at(b)));
        let mobs = leaving_keys(&lv.store, &lv.bodies.mobs, |_, b| {
            leaving.contains(&b.id.get())
        });
        let items = leaving_keys(&lv.store, &lv.bodies.items, |_, b| gone(at(b)));
        let orbs = leaving_keys(&lv.store, &lv.bodies.orbs, |_, b| gone(at(b)));
        self.evict_unloaded(lp, Family::Boat, boats, Forget::Entity, &mut removed);
        self.evict_unloaded(
            lp,
            Family::Crystal,
            crystals,
            Forget::Transient,
            &mut removed,
        );
        self.evict_unloaded(
            lp,
            Family::OminousSpawner,
            spawners,
            Forget::Entity,
            &mut removed,
        );
        for key in dragons {
            #[cfg(feature = "state-digest")]
            {
                let dim = lp.common.lv.dim();
                if let Some(base) = lp.common.lv.store.base(key) {
                    crate::game::record_departure!(
                        dim,
                        base.id.get(),
                        "minecraft:ender_dragon",
                        Some("unloaded_to_chunk")
                    );
                }
            }
            self.discard_resident_dragon(lp, key);
        }
        self.evict_unloaded(lp, Family::Cart, carts, Forget::Entity, &mut removed);
        self.evict_unloaded(lp, Family::Fangs, fangs, Forget::Entity, &mut removed);
        self.evict_unloaded(lp, Family::Other, others, Forget::Entity, &mut removed);
        self.evict_unloaded(lp, Family::EyeOfEnder, eyes, Forget::Entity, &mut removed);
        self.evict_unloaded(lp, Family::ArmorStand, stands, Forget::Entity, &mut removed);
        self.evict_unloaded(lp, Family::ItemFrame, frames, Forget::Entity, &mut removed);
        self.evict_unloaded(
            lp,
            Family::Painting,
            paintings,
            Forget::Entity,
            &mut removed,
        );
        self.evict_unloaded(lp, Family::Cushion, cushions, Forget::Entity, &mut removed);
        self.evict_unloaded(lp, Family::Cloud, clouds, Forget::Entity, &mut removed);
        self.evict_unloaded(lp, Family::Bolt, bolts, Forget::Entity, &mut removed);
        self.evict_unloaded(lp, Family::Mob, mobs, Forget::Entity, &mut removed);
        self.evict_unloaded(lp, Family::Item, items, Forget::Entity, &mut removed);
        self.evict_unloaded(lp, Family::Orb, orbs, Forget::Transient, &mut removed);
        // Unloaded with their chunk: PersistentEntitySectionManager.stopTracking.
        self.native_leaves_flush(lp);
        let lv = &lp.common.lv;
        // the ones saved with the chunk go with it (a trident too, unsaved).
        let projectiles = leaving_keys(&lv.store, &lv.bodies.projectiles, |p, b| {
            (entity_nbt::saved_with_chunk(p) || p.arrow.is_some()) && gone(at(b))
        });
        let falling = leaving_keys(&lv.store, &lv.bodies.falling, |_, b| gone(at(b)));
        let rockets = leaving_keys(&lv.store, &lv.bodies.rockets, |_, b| gone(at(b)));
        let tridents = leaving_keys(&lv.store, &lv.bodies.tridents, |_, b| gone(at(b)));
        let tnts = leaving_keys(&lv.store, &lv.bodies.tnts, |_, b| gone(at(b)));
        let general = leaving_keys(&lv.store, &lv.bodies.general, |_, b| {
            leaving.contains(&b.id.get())
        });
        self.evict_unloaded(
            lp,
            Family::Projectile,
            projectiles,
            Forget::Entity,
            &mut removed,
        );
        self.evict_unloaded(
            lp,
            Family::Falling,
            falling,
            Forget::Transient,
            &mut removed,
        );
        self.evict_unloaded(lp, Family::Rocket, rockets, Forget::Transient, &mut removed);
        self.evict_unloaded(
            lp,
            Family::Trident,
            tridents,
            Forget::Transient,
            &mut removed,
        );
        self.evict_unloaded(lp, Family::Tnt, tnts, Forget::Transient, &mut removed);
        self.evict_unloaded(lp, Family::General, general, Forget::Entity, &mut removed);
        lp.common
            .lv
            .persist
            .anon
            .retain(|_, (at, _)| !keys.contains(&chunk_of(*at)));
        for id in removed {
            self.forget_entity(lp, id);
        }
    }

    #[inline(always)]
    fn evict_unloaded(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        family: Family,
        keys: Vec<EntityKey>,
        forget: Forget,
        removed: &mut Vec<u32>,
    ) {
        #[cfg(feature = "state-digest")]
        let dim = lp.common.lv.dim();
        for key in keys {
            let Some(base) = lp.common.lv.store.base(key) else {
                continue;
            };
            let id = base.id.get();
            crate::game::record_departure!(dim, id, kind_id(base.kind), Some("unloaded_to_chunk"));
            self.edit_server(lp)
                .remove(key, RemovalReason::UnloadedToChunk);
            lp.common.lv.bodies.remove(family, key);
            match forget {
                Forget::Entity => removed.push(id),
                Forget::Transient => {}
            }
        }
    }
}
