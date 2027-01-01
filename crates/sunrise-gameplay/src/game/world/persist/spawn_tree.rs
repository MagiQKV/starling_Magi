//! Configured spawner NBT, decoded once and held until the spawn pass finishes.
use super::{Tag, entity_nbt};
use crate::game::server_side::lan_entities::{candidate_entity_id, commit_next_entity_id};
use sunrise_core::fast_hash::FxHashSet;
use sunrise_gameplay_common::game::general::GeneralEntityRecord;
use sunrise_sim::mobs::{Mob, MobSyncedWork};
use sunrise_sim::store::{base::EntityBase, cold::ColdBase};

pub struct SpawnTree(Vec<Member>);

struct Member {
    node: Node,
    tag: Tag,
    uuid: [i32; 4],
    parent: Option<usize>,
    resident: bool,
}

enum Node {
    Mob(Box<(EntityBase, ColdBase, Mob, MobSyncedWork)>),
    General(usize, GeneralEntityRecord),
}

fn spawn_tags(tag: &Tag) -> impl Iterator<Item = String> + '_ {
    let tags = match tag.get("Tags") {
        Some(Tag::List(tags)) => tags.as_slice(),
        _ => &[],
    };
    tags.iter().filter_map(|tag| match tag {
        Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    })
}

impl SpawnTree {
    /// `EntityType.loadPassengersRecursive`: read each supported member before
    /// its descendants. A record that cannot be decoded contributes no branch.
    pub(in crate::game) fn decode(game: &crate::game::ServerGame<'_>, tag: Tag) -> Option<Self> {
        let mut members = Vec::new();
        let mut todo = vec![(None, tag)];
        while let Some((parent, mut tag)) = todo.pop() {
            let Tag::Compound(raw) = &mut tag else {
                continue;
            };
            let riders = raw.remove(&"Passengers".into());
            let Some(kind) = entity_nbt::kind(&tag) else {
                continue;
            };
            let (node, uuid) = if game.res.mob_types().contains_key(&kind) {
                crate::game::ServerGame::normalize_loaded_mob_tags(&mut tag);
                let (random, fresh_uuid) = sunrise_sim::mobs::living_random();
                let uuid = entity_nbt::uuid(&tag).unwrap_or(fresh_uuid);
                let provisional = candidate_entity_id(game.server.next_entity);
                let Some((base, cold, mut mob, mut synced)) =
                    game.decode_loaded_mob(&tag, provisional, uuid, random, true)
                else {
                    continue;
                };
                entity_nbt::read_mob_variants(&mob, &mut synced, &tag, game.world_variants());
                mob.extra.spawn_tags = spawn_tags(&tag).collect();
                (Node::Mob(Box::new((base, cold, mob, synced))), uuid)
            } else if let Some((slot, record)) =
                crate::game::ServerGame::decode_general_spawn_passenger(&tag, &kind)
            {
                let uuid = record.uuid;
                (Node::General(slot, record), uuid)
            } else {
                continue;
            };
            let index = members.len();
            members.push(Member {
                node,
                tag,
                uuid,
                parent,
                resident: false,
            });
            if let Some(Tag::List(riders)) = riders {
                todo.extend(riders.into_iter().rev().map(|rider| (Some(index), rider)));
            }
        }
        (!members.is_empty()).then_some(Self(members))
    }

    pub(in crate::game) fn root_mob(&self) -> Option<(&EntityBase, &Mob, &MobSyncedWork)> {
        match &self.0[0].node {
            Node::Mob(mob) => Some((&mob.0, &mob.2, &mob.3)),
            Node::General(..) => None,
        }
    }

    pub(in crate::game) fn root_mob_mut(
        &mut self,
    ) -> Option<(
        &mut EntityBase,
        &mut ColdBase,
        &mut Mob,
        &mut MobSyncedWork,
        &mut Tag,
    )> {
        let root = &mut self.0[0];
        match &mut root.node {
            Node::Mob(mob) => {
                let (base, cold, mob, synced) = mob.as_mut();
                Some((base, cold, mob, synced, &mut root.tag))
            }
            Node::General(..) => None,
        }
    }

    pub(in crate::game::server_side) fn root_uuid(&self) -> [i32; 4] {
        self.0[0].uuid
    }

    /// `ServerLevel.tryAddFreshEntityWithPassengers`: compare the whole tree
    /// to the UUIDs already loaded before this attempt. Then offer every node
    /// in `Entity.getSelfAndPassengers` order to `addEntityUuid`, so only the
    /// first occurrence of an internal duplicate joins the level.
    pub(in crate::game::server_side) fn admit(
        &mut self,
        pending: &mut FxHashSet<[i32; 4]>, // LOOKUP
        loaded: impl Fn([i32; 4]) -> bool,
    ) -> bool {
        if self
            .0
            .iter()
            .any(|member| pending.contains(&member.uuid) || loaded(member.uuid))
        {
            return false;
        }
        for member in &mut self.0 {
            member.resident = pending.insert(member.uuid);
        }
        true
    }

    // Only mobs of the supported passenger families block construction or
    // null-source collision, and only mob types can be spawner roots here.
    pub(in crate::game::server_side) fn resident_mobs(
        &self,
    ) -> impl Iterator<Item = (&EntityBase, &Mob, &MobSyncedWork)> {
        self.0.iter().filter_map(|m| match (&m.node, m.resident) {
            (Node::Mob(mob), true) => Some((&mob.0, &mob.2, &mob.3)),
            _ => None,
        })
    }

    pub(in crate::game) fn install(
        self,
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut crate::game::ServerGame<'_>,
    ) -> u32 {
        let mut ids = Vec::with_capacity(self.0.len());
        for Member {
            node,
            mut tag,
            uuid,
            parent,
            resident,
        } in self.0
        {
            let mount = parent.and_then(|i| ids[i]);
            let id = match node {
                Node::Mob(boxed) if resident => {
                    let (base, mut cold, mut mob, synced) = *boxed;
                    let id = commit_next_entity_id(&mut game.server.next_entity);
                    mob.attach_mod_parts();
                    let tags = std::mem::take(&mut mob.extra.spawn_tags);
                    if !spawn_tags(&tag).eq(tags.iter().cloned())
                        && let Tag::Compound(raw) = &mut tag
                    {
                        if tags.is_empty() {
                            raw.remove(&"Tags".into());
                        } else {
                            raw.insert(
                                "Tags".into(),
                                Tag::List(
                                    tags.into_iter()
                                        .map(|tag| Tag::String(tag.as_str().into()))
                                        .collect(),
                                ),
                            );
                        }
                        sunrise_sim::store::codec::load_tags_fresh(raw, &mut cold);
                    }
                    game.install_loaded_mob(
                        lp,
                        id,
                        (base, cold, mob, synced, uuid),
                        tag,
                        mount,
                        false,
                    )
                }
                Node::General(slot, record) if resident => {
                    Some(game.insert_general_row(lp, slot, record, &tag, mount))
                }
                // A refused duplicate is not admitted; its descendants load independently.
                Node::Mob(_) | Node::General(..) => None,
            };
            ids.push(id);
        }
        ids[0].expect("an admitted tree's first member joins the level")
    }
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn install_generated_mobs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pack: Vec<sunrise_sim::vanillagen::GeneratedMob>,
    ) {
        let before_pack = self.server.next_entity;
        let mut ids = Vec::new();
        for sunrise_sim::vanillagen::GeneratedMob {
            id: provisional,
            mount,
            body,
            synced,
            uuid,
            tag,
        } in pack
        {
            let mount = mount.and_then(|old| {
                ids.iter()
                    .find_map(|&(provisional, real)| (provisional == old).then_some(real))
            });
            let real = commit_next_entity_id(&mut self.server.next_entity);
            let tag = Tag::Compound(tag);
            let Some((base, cold, _, _)) =
                self.decode_loaded_mob(&tag, real, uuid, body.random.clone(), false)
            else {
                continue;
            };
            let Some(id) = self.install_loaded_mob(
                lp,
                real,
                (base, cold, body, synced, uuid),
                tag,
                mount,
                false,
            ) else {
                continue;
            };
            ids.push((provisional, id));
        }
        self.lan_add_joined_since(lp, before_pack);
    }
}
