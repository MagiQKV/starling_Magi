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
    pub(in crate::game::client_side) fn dynamic_light_sources(
        &self,
        alpha: f64,
    ) -> impl Iterator<Item = (Source, Option<&str>)> {
        let lum = self
            .client
            .settings
            .extras
            .dynamic_lights
            .then(|| self.luminance());
        lum.into_iter().flat_map(move |lum| {
            let player = self
                .common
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
                            self.common.stack_in(self.common.selected).map(|s| &*s.item),
                            self.common.stack_in(OFFHAND_SLOT).map(|s| &*s.item),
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
            let mobs = self
                .common
                .entities
                .mobs
                .iter()
                .filter(|m| !m.removed)
                .filter_map(move |m| {
                    let (level, item) = brighter(
                        lum,
                        [m.extra.main_hand_id(), m.extra.off_hand_id()],
                        m.is_on_fire_with_synced(self.tracked_entity_on_fire(m.core.id)),
                    );
                    if level == 0 {
                        return None;
                    }
                    let at = m.previous.lerp(m.core.position, alpha);
                    Some((
                        Source {
                            at: DVec3::new(at.x, at.y + f64::from(m.height()) * 0.6, at.z),
                            level,
                        },
                        item,
                    ))
                });
            let dropped = self
                .common
                .entities
                .dropped
                .iter()
                .filter_map(move |dropped| {
                    let (level, item) = brighter(
                        lum,
                        [Some(&*dropped.stack.item), None],
                        self.dropped_item_is_on_fire(dropped),
                    );
                    if level == 0 {
                        return None;
                    }
                    let at = dropped.previous.lerp(dropped.core.position, alpha);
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
        camera: DVec3,
        alpha: f64,
    ) {
        let _span = sunrise_level::spans::guard("pr_light_gather");
        let mut out = std::mem::take(&mut self.client.dynamic_lights);
        dynamic_light::select_iter(
            self.dynamic_light_sources(alpha).map(|(s, _)| s),
            camera,
            &mut out,
        );
        self.client.dynamic_lights = out;
    }
}
