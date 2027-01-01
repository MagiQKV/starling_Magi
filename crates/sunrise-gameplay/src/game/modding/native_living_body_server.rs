use super::commands::Target;
use crate::game::ServerGame;

impl ServerGame<'_> {
    /// The entity id `who` names as a hit's causing entity: a mob's own, the player in place's
    /// for `Who::Player`; 0 for none.
    pub(in crate::game) fn causer_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        who: Option<sunrise_sim::mobs::Who>,
    ) -> i32 {
        match who {
            Some(sunrise_sim::mobs::Who::Mob(id)) => id as i32,
            Some(sunrise_sim::mobs::Who::Player) => {
                lp.common.pl.player.as_ref().map_or(0, |p| p.entity_id)
            }
            None => 0,
        }
    }
    /// `causing` when that entity is resident in the level the hit lands in, else 0: a causer in
    /// another level is never lent (`HitHost::causing`); the source keeps naming it.
    pub(in crate::game) fn causer_in_hit_level(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        causing: i32,
    ) -> i32 {
        use sunrise_gameplay_common::game::side_ops::world::WorldSideGameExt as _;
        let here = causing != 0
            && self
                .side_server_resident_entity(
                    lp,
                    sunrise_gameplay_common::game::entity_ids::entity_id_bits(causing),
                )
                .is_some_and(|resident| resident.dim.key() == lp.common.lv.dim().key());
        if here { causing } else { 0 }
    }
    /// The guest whose entity id `id` is, when the `LivingRef` reads answer for it from its hub
    /// record now (`Target::Guest`, not the player in place): the causing entity a hit may lend
    /// read-only ([`HitLend::parked_guest`](sunrise_client::health::HitLend::parked_guest)).
    /// None for anything else, so a hit's view never answers where `LivingRef` does not.
    pub(in crate::game) fn native_parked_causer(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: i32,
    ) -> Option<u32> {
        let entity = self.server_mint_entity(
            lp,
            sunrise_gameplay_common::game::entity_ids::entity_id_bits(id),
        )?;
        let living = mod_api::LivingRef::new(entity);
        match self.native_living_target(lp, living)? {
            Target::Guest(conn) if self.server.players.actor_conn() != Some(conn) => Some(conn),
            _ => None,
        }
    }
}

#[cfg(test)]
mod issue_6336_tests {
    use std::sync::{Arc, Mutex, mpsc};

    use mod_api::{Flow, HitHost, Hooks, LivingIncomingDamageEvent, ModEntry, Mods};
    use sunrise_gameplay_common::game::{creatures::KnownCause, entity_ids::entity_id_bits};
    use sunrise_protocol::packets::configuration::ClientInformation;
    use sunrise_sim::lan::{Joined, PlayerSender, guest::Guest};

    use crate::game::{
        native_entity_refs::tests::with_game,
        native_guest_turn_tests::{give_admitted_guest_body, open_fixture_hub, place_host},
    };

    /// A guest id with the high bit set is stored as a negative `i32`; reading
    /// it back must keep every bit, not refuse the id (#6336).
    #[test]
    fn issue_6336_a_high_bit_guest_id_reads_back_as_its_bits() {
        let wire = 0x8000_0001_u32 as i32;
        assert_eq!(entity_id_bits(wire), 0x8000_0001);
        assert_eq!(entity_id_bits(-1), u32::MAX);
    }

    #[test]
    #[ignore = "daily"]
    fn a_high_bit_guest_id_survives_both_hit_views() {
        const NAME: &str = "game::server_side::native_living_body_server::issue_6336_tests::a_high_bit_guest_id_survives_both_hit_views";
        const GUEST_ID: u32 = 0x8000_0001;
        const CONN: u32 = 12;

        struct RecordHitViews(Arc<Mutex<Vec<[Option<u32>; 2]>>>);

        #[mod_api::__subscriptions]
        impl Hooks for RecordHitViews {
            fn living_incoming_damage(
                &self,
                hit: &mut dyn HitHost,
                _: &mut LivingIncomingDamageEvent<'_>,
            ) -> Flow {
                self.0.lock().unwrap().push([
                    hit.victim().map(|view| view.id().get()),
                    hit.causing().map(|view| view.id().get()),
                ]);
                Flow::Cancel
            }
        }

        sunrise_gameplay_common::game::in_own_process(NAME, || {
            mod_platform::__private::test_platform::install();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let mods: Mods = vec![ModEntry::new(
                "record-hit-views",
                Box::new(RecordHitViews(Arc::clone(&seen))),
            )]
            .into();
            mod_platform::testing::with_mods(mods, || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        place_host(game, lp);
                        open_fixture_hub(game, lp);
                        let (tx, _rx) = mpsc::channel();
                        let mut guest = Guest::new(
                            sunrise_sim::lan::TestSlab::new().alloc(),
                            Joined {
                                conn: CONN,
                                uuid: u128::from(CONN),
                                name: "guest12".into(),
                                properties: Vec::new(),
                                info: ClientInformation::new(8),
                                brand: String::new(),
                                sender: PlayerSender::new(tx, Arc::default()),
                                latency: Arc::default(),
                                address: "127.0.0.1:1".parse().unwrap(),
                                expected: false,
                            },
                            GUEST_ID as i32,
                            [3.0, 64.0, 5.0],
                            10,
                        );
                        guest.placed = true;
                        guest.loaded = true;
                        guest.load_timeout = 0;
                        guest.player = sunrise_sim::lan::PlayerSlab::allocate(
                            &mut game.server.players,
                            sunrise_sim::lan::ActorIdentity {
                                conn: guest.conn,
                                uuid: guest.uuid,
                                entity_id: guest.entity_id,
                                fake: guest.is_fake(),
                                name: guest.name.as_str().into(),
                            },
                        )
                        .unwrap();
                        game.server
                            .players
                            .get_mut(guest.player)
                            .unwrap()
                            .body_parts()
                            .seed([3.0, 64.0, 5.0]);
                        let lan = game.server.lan.as_mut().unwrap();
                        lan.hub.guests.push(guest, &mut game.server.players);
                        let mut body = sunrise_sim::motion::PlayerMotion::new(
                            game.motion,
                            sunrise_core::geometry::Vec3::new(3.0, 64.0, 5.0),
                        );
                        body.entity_id = GUEST_ID as i32;
                        give_admitted_guest_body(game, lp, CONN, body, false);

                        // DamageSource.getEntity names the parked guest while the host takes the hit.
                        let _ = game.hurt_player_from(
                            lp,
                            1.0,
                            None,
                            "minecraft:generic",
                            KnownCause::Entity(GUEST_ID),
                            false,
                        );
                        // The next hit reads Entity.getId from the guest's acting victim body.
                        game.as_player(lp, CONN, |game, lp| {
                            game.hurt_player_by(lp, "minecraft:generic", 1.0)
                        })
                        .unwrap();
                    })
                });
            });
            assert_eq!(
                seen.lock().unwrap().as_slice(),
                [[Some(99), Some(GUEST_ID)], [Some(GUEST_ID), None]],
            );
        });
    }
}
