#![cfg(test)]

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use mod_api::{Hooks, ModEntry, ServerHost, XpOrbTargetingEvent};
    use std::sync::{Arc, Mutex};
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::entities::ExperienceOrb;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        entity_store::FamilyBody,
        key::EntityKey,
    };
    use {
        sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan,
        sunrise_gameplay_common::game::server_side::native_item_places::tests::guest,
    };

    /// What the hook heard: the orb's id, the scan distance and the default
    /// player's UUID.
    type Heard = Arc<Mutex<Vec<(u32, f64, Option<u128>)>>>;

    /// Sends orb 900 to the far guest (UUID 124) and orb 901 to no one.
    struct Shepherd(Heard);
    #[mod_api::__subscriptions]
    impl Hooks for Shepherd {
        fn xp_orb_targeting(&self, host: &mut dyn ServerHost, e: &mut XpOrbTargetingEvent<'_>) {
            let row = (
                e.orb.id().get(),
                e.scan_distance,
                e.following.map(|p| p.uuid()),
            );
            self.0.lock().unwrap().push(row);
            match e.orb.id().get() {
                900 => *e.following = host.player(124),
                901 => *e.following = None,
                _ => {}
            }
        }
    }

    fn admit_orb(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        at: [f64; 3],
    ) -> EntityKey {
        let at = Vec3::new(at[0], at[1], at[2]);
        let kind = mod_api::__private::entity_types::EXPERIENCE_ORB;
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            at,
            DEFAULT_MAX_AIR,
        );
        let orb = ExperienceOrb::new(at, 1);
        let bounds = orb.bounds_at(at);
        sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::new(),
            bounds,
            FamilyBody::for_kind(kind),
            &[],
            true,
            |bodies, key| {
                bodies.orbs.insert(key, orb);
            },
        )
        .unwrap()
    }

    /// `XpOrbTargetingEvent`: each orb asks with the nearest guest as the
    /// default; a mod sends one orb to a guest out of range and stops another,
    /// and an orb it leaves alone keeps the default.
    #[test]
    #[ignore = "daily"]
    fn a_mod_chooses_whom_each_orb_follows() {
        let heard = Heard::default();
        let mods = vec![ModEntry::new("shepherd", Box::new(Shepherd(heard.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    open_to_lan(game, lp);
                    let server = &mut game.server;
                    for (conn, x) in [(1, 0.0), (2, 30.0)] {
                        let mut g = guest(conn);
                        g.loaded = true;
                        g.player = sunrise_sim::lan::PlayerSlab::allocate(
                            &mut server.players,
                            sunrise_sim::lan::ActorIdentity {
                                conn: g.conn,
                                uuid: g.uuid,
                                entity_id: g.entity_id,
                                fake: g.is_fake(),
                                name: g.name.as_str().into(),
                            },
                        )
                        .unwrap();
                        server
                            .players
                            .get_mut(g.player)
                            .unwrap()
                            .body_parts()
                            .seed([x, 64.0, 0.0]);
                        let guests = &mut server.lan.as_mut().unwrap().hub.guests;
                        guests.push(g, &mut server.players);
                    }
                    let keys = [900, 901, 902].map(|id| admit_orb(game, lp, id, [1.0, 64.0, 0.0]));
                    let followed = game.orb_followed(lp);
                    let first = &game.server.lan.as_ref().unwrap().hub.guests[0];
                    let record = game.server.players.get(first.player).unwrap();
                    let half = first.eye_height(record.body_view(), record.mode_view()) / 2.0;
                    let eye = |x: f64| [x, 64.0 + half, 0.0];
                    let targets: Vec<_> = keys
                        .iter()
                        .map(|&key| game.orb_target(lp, key, &followed))
                        .collect();
                    assert_eq!(targets, [Some(eye(30.0)), None, Some(eye(0.0))]);
                    let default = (8.0, Some(123));
                    let heard = heard.lock().unwrap();
                    assert_eq!(*heard, [900, 901, 902].map(|id| (id, default.0, default.1)));
                });
            });
        });
    }
}
