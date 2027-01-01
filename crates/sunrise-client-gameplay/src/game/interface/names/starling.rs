//! Starling's part of names.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

impl crate::game::ClientGame<'_> {
    /// Starling: on a server, the visible custom names of the other objects (boats, carts, items,
    /// interactions), styled as the server sent them. Players, mobs, armor stands (the holograms),
    /// item frames and displays name themselves above.
    pub(super) fn remote_name_tags(
        &self,
        lp: &crate::game::ClientTurn,
        camera: glam::DVec3,
        tags: &mut Vec<NameTag>,
    ) {
        if self.client.remote.is_none() {
            return;
        }
        let store = &self.client.replica_store;
        let bodies = &lp.common.lv.bodies;
        for (key, base) in store.view().iter_bases() {
            if !base.synced().custom_name_visible()
                || bodies.mobs.get(key).is_some()
                || bodies.armor_stands.get(key).is_some()
                || bodies.item_frames.get(key).is_some()
                || self.client.replicas.is_local_key(key)
                || self.display_view(key).is_some()
            {
                continue;
            }
            let Some(name) = store.cold(key).and_then(|cold| cold.custom_name()) else {
                continue;
            };
            let (Some(wire), Some(kind)) = (
                self.client.replicas.wire_of_key(key),
                crate::game::client_side::replicas::replica_kind_name(base.kind),
            ) else {
                continue;
            };
            if kind == "minecraft:player" {
                continue;
            }
            // EntityAttachment.NAME_TAG: the entity's height, then 0.5 up.
            let p = base.position();
            let origin = glam::DVec3::new(p.x, p.y, p.z);
            let height = store.bounds(key).map_or(0.0, |b| b.max_position().y - p.y);
            let at = origin + glam::DVec3::Y * (height + 0.5);
            if at.distance_squared(camera) >= 64.0 * 64.0 {
                continue;
            }
            let light = lp.common.lv.world.light(
                at.x.floor() as i32,
                at.y.floor() as i32,
                at.z.floor() as i32,
            );
            tags.push(NameTag {
                at,
                lines: smallvec![(
                    sunrise_sim::entity_nbt::name_text(name).resolve_legacy(),
                    0.0
                )],
                light,
                discrete: false,
                entity_id: wire.get(),
                kind: TagKind::Fixed(kind),
                origin,
                score: true,
            });
        }
    }
}
