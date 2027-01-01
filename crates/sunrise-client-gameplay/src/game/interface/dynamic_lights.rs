//! Sunrise Extras' dynamic lights (`sunrise_client::dynamic_light`): the light sources near the
//! camera this frame. Nothing is gathered while the extra is off.
use crate::game::ClientGame;
use glam::DVec3;
use sunrise_client::dynamic_light::{self, BURNING, Luminance, Source};
use sunrise_gameplay_common::game::held_items::OFFHAND_SLOT;

/// The brighter hand (the second wins ties), or fire if it outshines both. Item names
/// borrow the entity's stack; even sources outside the selected MAX need no allocation.
fn brighter<'a>(
    lum: &Luminance,
    items: [Option<&'a str>; 2],
    on_fire: bool,
) -> (u8, Option<&'a str>) {
    let (level, item) = items
        .into_iter()
        .flatten()
        .map(|i| (lum.of(i), Some(i)))
        .max_by_key(|(level, _)| *level)
        .unwrap_or((0, None));
    if on_fire && BURNING > level {
        (BURNING, None)
    } else {
        (level, item.filter(|_| level > 0))
    }
}

impl ClientGame<'_> {
    /// How brightly each item glows, built on first use.
    pub(in crate::game::client_side) fn luminance(&self) -> &Luminance {
        self.client.luminance.get_or_init(|| {
            Luminance::new(self.common.res.facts(), self.common.pack.assets.registry)
        })
    }
    /// The player's, mobs' and dropped items' sources in their original order, with borrowed
    /// item names (none for fire). Nothing, including luminance, is visited while disabled.
    pub(in crate::game::client_side) fn dynamic_light_sources<'a>(
        &self,
        lp: &'a crate::game::ClientTurn,
        alpha: f64,
    ) -> impl Iterator<Item = (Source, Option<&'a str>)> {
        let lum = self
            .client
            .settings
            .extras
            .dynamic_lights
            .then(|| self.luminance());
        lum.into_iter().flat_map(move |lum| {
            let player = lp
                .common
                .pl
                .player
                .as_ref()
                .filter(|p| !p.spectator)
                .map(move |p| {
                    let feet = self
                        .common
                        .previous_position
                        .lerp(p.position, self.common.clock.camera_fraction());
                    let (level, item) = brighter(
                        lum,
                        [
                            self.common
                                .stack_in(&lp.common, lp.common.pl.selected)
                                .map(|s| &*s.item),
                            self.common
                                .stack_in(&lp.common, OFFHAND_SLOT)
                                .map(|s| &*s.item),
                        ],
                        p.is_on_fire(),
                    );
                    (
                        Source {
                            at: DVec3::new(feet.x, feet.y + 1.2, feet.z),
                            level,
                        },
                        item,
                    )
                });
            let mobs = lp.common.lv.bodies.mobs.iter().filter_map(move |(key, m)| {
                let base = self.client.replica_store.base(key)?;
                if base.is_removed() {
                    return None;
                }
                let wire = self.client.replicas.wire_of_key(key)?;
                let (level, item) = brighter(
                    lum,
                    [m.extra.main_hand_id(), m.extra.off_hand_id()],
                    m.is_on_fire_with_synced(base, self.tracked_entity_on_fire(wire.get())),
                );
                if level == 0 {
                    return None;
                }
                let old = self.client.replicas.live_pose(key)?.old_pos;
                let at = old.lerp(base.position(), alpha);
                Some((
                    Source {
                        at: DVec3::new(at.x, at.y + f64::from(m.height()) * 0.6, at.z),
                        level,
                    },
                    item,
                ))
            });
            let dropped = lp
                .common
                .lv
                .bodies
                .items
                .iter()
                .filter_map(move |(key, dropped)| {
                    let base = self.client.replica_store.base(key)?;
                    let (level, item) = brighter(
                        lum,
                        [Some(&*dropped.stack.item), None],
                        self.dropped_item_is_on_fire(key, dropped),
                    );
                    if level == 0 {
                        return None;
                    }
                    let old = self.client.replicas.live_pose(key)?.old_pos;
                    let at = old.lerp(base.position(), alpha);
                    Some((
                        Source {
                            at: DVec3::new(at.x, at.y + 0.25, at.z),
                            level,
                        },
                        item,
                    ))
                });
            player.into_iter().chain(mobs).chain(dropped)
        })
    }
    /// The nearest MAX sources, without building an intermediate list or owning item names.
    pub(in crate::game::client_side) fn gather_dynamic_lights(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: DVec3,
        alpha: f64,
    ) {
        let _span = sunrise_level::spans::guard("pr_light_gather");
        let mut out = std::mem::take(&mut self.client.dynamic_lights);
        dynamic_light::select_iter(
            self.dynamic_light_sources(lp, alpha).map(|(s, _)| s),
            camera,
            &mut out,
        );
        self.client.dynamic_lights = out;
    }
}
