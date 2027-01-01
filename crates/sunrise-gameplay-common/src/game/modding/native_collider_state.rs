use crate::game::Dim;
use std::collections::{HashMap, HashSet};
use sunrise_core::{
    geometry::Vec3,
    nbt::{Compound, Tag},
};
use sunrise_level::fast_hash::FxHashMap;
use sunrise_mod_runtime::attachments::Attachments;
use sunrise_sim::colliders::ColliderState;
use sunrise_sim::store::riding::{RideAddress, RidingGraph};

/// The per-entity maps the game keeps by entity id: attachments, and colliders. It reads as
/// the attachments map, which is what most of the game wants; the colliders are beside it so
/// that what saves, loads and forgets an entity's attachments handles its collider too.
#[derive(Default)]
pub struct EntityMaps {
    pub(in crate::game) attachments: FxHashMap<u32, Attachments>, // LOOKUP
    pub(in crate::game) colliders: FxHashMap<u32, ColliderState>, // LOOKUP
    /// The ids of the colliders each level holds, so a level's tick places only its own.
    pub(in crate::game) by_level: HashMap<Dim, HashSet<u32>>,
}

impl std::ops::Deref for EntityMaps {
    type Target = FxHashMap<u32, Attachments>;
    fn deref(&self) -> &Self::Target {
        &self.attachments
    }
}

impl std::ops::DerefMut for EntityMaps {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.attachments
    }
}

impl EntityMaps {
    pub fn collider(&self, id: u32) -> Option<&ColliderState> {
        self.colliders.get(&id)
    }

    pub fn collider_mut(&mut self, id: u32) -> Option<&mut ColliderState> {
        self.colliders.get_mut(&id)
    }

    /// Gives the entity `id`, which stands in `level`, this collider.
    pub fn insert_collider(&mut self, id: u32, level: Dim, entry: ColliderState) {
        if self.colliders.insert(id, entry).is_some() {
            self.unindex(id);
        }
        self.by_level.entry(level).or_default().insert(id);
    }

    /// Takes the collider off the entity, wherever it stands.
    pub fn remove_collider(&mut self, id: u32) -> bool {
        let had = self.colliders.remove(&id).is_some();
        if had {
            self.unindex(id);
        }
        had
    }

    /// The entity `id` arrived in `level` with its collider.
    pub fn move_collider(&mut self, id: u32, level: Dim) {
        if self.colliders.contains_key(&id) {
            self.unindex(id);
            self.by_level.entry(level).or_default().insert(id);
        }
    }

    /// Re-keys the collider from `old_id` to `new_id` in `level`.
    pub fn rekey_collider(&mut self, old_id: u32, new_id: u32, level: Dim) {
        if let Some(entry) = self.colliders.remove(&old_id) {
            self.unindex(old_id);
            self.insert_collider(new_id, level, entry);
        }
    }

    pub(in crate::game) fn unindex(&mut self, id: u32) {
        self.by_level.retain(|_, ids| {
            ids.remove(&id);
            !ids.is_empty()
        });
    }

    /// The ids of the colliders in `level`.
    pub fn colliders_in(&self, level: Dim) -> impl Iterator<Item = u32> + '_ {
        self.by_level.get(&level).into_iter().flatten().copied()
    }

    /// Writes the entity's collider into its saved compound.
    pub fn write_collider(&self, root: &mut Compound, id: u32) {
        match self.colliders.get(&id) {
            Some(entry) => {
                root.insert(SAVE_KEY.into(), Tag::Compound(entry.to_nbt()));
            }
            None => {
                root.remove(&SAVE_KEY.into());
            }
        }
    }
}

/// What a placed collider was made from: when all of these are as they were, so is it.
#[derive(PartialEq)]
pub struct PlacementKey {
    pub id: u32,
    pub serial: u64,
    pub origin: [u64; 3],
    /// The entities of its vehicle stack.
    pub stack: Vec<u32>,
}

/// The vehicle stack of `id`: its root and every rider below it, `id` included.
pub fn stack_in_graph<O: RideAddress>(graph: &RidingGraph<O>, id: O) -> Vec<O> {
    let root = graph.root_of(id);
    let mut stack = vec![root];
    stack.extend(graph.all_passengers_preorder(root));
    stack
}

pub fn origin_bits(origin: Vec3) -> [u64; 3] {
    [origin.x.to_bits(), origin.y.to_bits(), origin.z.to_bits()]
}

pub struct Placement {
    pub keys: Vec<PlacementKey>,
    pub prepared: sunrise_world::moving_colliders::Prepared,
}

/// The placements of each level's colliders, kept from tick to tick.
#[derive(Default)]
pub struct Placements(pub HashMap<Dim, Placement>);

/// The save key of an entity's collider, beside its attachments.
pub const SAVE_KEY: &str = "SunriseCollider";
