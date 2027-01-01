use super::actors::Actors;
use crate::game::{ServerGame, server_side::ServerTurn};
use mod_api::{__private::entity_types as vt, EntityTypeKey};
use sunrise_gameplay_common::game::mounts_common::steering_item;
use sunrise_items::items::EntityTypeTags;
use sunrise_sim::{
    lan::{PlayerKey, player_record::PlayerBody},
    mobs::{Mob, Species, happy_ghast},
    store::{
        classes_generated::kind_spec,
        entity_store::{FamilyBody, PlayerSyncedBody, StoreView},
        occupant::ServerOccupant,
        riding::RidingGraph,
        riding_authority::{self, ControlFacts, MoveFacts, Side},
    },
};

/// Optional equipment and saddle control flags not stored on `EntityBase` or synced slots.
pub(in crate::game) trait ServerControlExt {
    fn saddled(&self, _o: ServerOccupant) -> bool {
        false
    }

    fn can_control_vehicle(&self, _o: ServerOccupant) -> bool {
        true
    }

    fn holding_carrot_on_a_stick(&self, _o: ServerOccupant) -> bool {
        false
    }

    fn holding_warped_fungus_on_a_stick(&self, _o: ServerOccupant) -> bool {
        false
    }

    fn wearing_body_armor(&self, _o: ServerOccupant) -> bool {
        false
    }

    fn on_still_timeout(&self, _o: ServerOccupant) -> bool {
        false
    }

    fn player_dead_or_dying(&self, _body: PlayerBody) -> Option<bool> {
        None
    }
}

/// Default empty control extensions when all facts come directly from the admitted store.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::game) struct NoControlExt;

impl ServerControlExt for NoControlExt {}

static NO_CONTROL_EXT: NoControlExt = NoControlExt;

/// Live per-occupant control facts read directly from the server game and turn.
pub(in crate::game) struct LiveServerControlExt<'a, 'g> {
    game: &'a ServerGame<'g>,
    lp: &'a ServerTurn,
}

impl<'a, 'g> LiveServerControlExt<'a, 'g> {
    pub(in crate::game) fn new(game: &'a ServerGame<'g>, lp: &'a ServerTurn) -> Self {
        Self { game, lp }
    }

    fn mob(&self, o: ServerOccupant) -> Option<&Mob> {
        self.lp.common.lv.bodies.mobs.get(o.entity_key()?)
    }

    fn player_hands(&self, key: PlayerKey) -> Option<(Option<&str>, Option<&str>)> {
        let players = &self.game.server.players;
        if let Some(record) = players.get(key) {
            let items = record.view();
            return Some((
                items.main_hand().map(|s| s.item.as_ref()),
                items.items.offhand.as_ref().map(|s| s.item.as_ref()),
            ));
        }
        let in_turn = match players.actor() {
            Some(actor) => actor == key,
            None => key == PlayerKey::CONSOLE,
        };
        in_turn.then(|| {
            let main = self
                .lp
                .common
                .pl
                .inventory
                .get(self.lp.common.pl.selected)
                .and_then(Option::as_ref)
                .map(|s| s.item.as_ref());
            let offhand = self.lp.common.pl.offhand.as_ref().map(|s| s.item.as_ref());
            (main, offhand)
        })
    }

    fn player_steers(&self, o: ServerOccupant, species: Species) -> bool {
        let Some(body) = o.player() else {
            return false;
        };
        let Some((main, offhand)) = self.player_hands(body.key) else {
            return false;
        };
        steering_item(species, main, offhand)
    }
}

impl ServerControlExt for LiveServerControlExt<'_, '_> {
    fn saddled(&self, o: ServerOccupant) -> bool {
        self.mob(o).is_some_and(|mob| mob.extra.saddled())
    }

    fn can_control_vehicle(&self, o: ServerOccupant) -> bool {
        let Some(mob) = self.mob(o) else {
            return true;
        };
        !self.game.common.res.items().entity_type_tags.has_bit(
            mob.kind.flags.entity_tag_slot,
            EntityTypeTags::NON_CONTROLLING_RIDER,
        )
    }

    fn holding_carrot_on_a_stick(&self, o: ServerOccupant) -> bool {
        self.player_steers(o, Species::Pig)
    }

    fn holding_warped_fungus_on_a_stick(&self, o: ServerOccupant) -> bool {
        self.player_steers(o, Species::Strider)
    }

    fn wearing_body_armor(&self, o: ServerOccupant) -> bool {
        self.mob(o).is_some_and(happy_ghast::wearing_harness)
    }

    fn on_still_timeout(&self, o: ServerOccupant) -> bool {
        self.mob(o).is_some_and(happy_ghast::on_still_timeout)
    }

    fn player_dead_or_dying(&self, body: PlayerBody) -> Option<bool> {
        let players = &self.game.server.players;
        if let Some(record) = players.get(body.key) {
            return (record.common.player.current_guard() == Some(body.guard)).then(|| {
                record
                    .common
                    .player
                    .as_ref()
                    .is_some_and(|m| m.health.health() <= 0.0)
            });
        }
        let in_turn = match players.actor() {
            Some(actor) => actor == body.key,
            None => body.key == PlayerKey::CONSOLE,
        };
        (in_turn && self.lp.common.pl.player.current_guard() == Some(body.guard)).then(|| {
            self.lp
                .common
                .pl
                .player
                .as_ref()
                .is_some_and(|m| m.health.health() <= 0.0)
        })
    }
}

/// Server control and movement facts bound directly to the admitted `StoreView` and `Actors`.
pub(in crate::game) struct ServerFacts<'a> {
    store: StoreView<'a, ServerOccupant>,
    actors: &'a dyn Actors,
    ext: &'a dyn ServerControlExt,
}

impl<'a> ServerFacts<'a> {
    pub(in crate::game) fn new(
        store: StoreView<'a, ServerOccupant>,
        actors: &'a dyn Actors,
    ) -> Self {
        Self {
            store,
            actors,
            ext: &NO_CONTROL_EXT,
        }
    }

    pub(in crate::game) fn with_ext(
        store: StoreView<'a, ServerOccupant>,
        actors: &'a dyn Actors,
        ext: &'a dyn ServerControlExt,
    ) -> Self {
        Self { store, actors, ext }
    }

    fn admitted(&self, o: ServerOccupant) -> bool {
        match o {
            ServerOccupant::Entity(key) => self.store.is_live(key),
            ServerOccupant::Player(body) => self.actors.mint_player_body(body.key) == Some(body),
        }
    }

    pub(in crate::game) fn is_admitted(&self, o: ServerOccupant) -> bool {
        self.admitted(o)
    }

    /// Vanilla `getControllingPassenger` of `vehicle`.
    pub(in crate::game) fn controlling_occupant(
        &self,
        g: &RidingGraph<ServerOccupant>,
        vehicle: ServerOccupant,
    ) -> Option<ServerOccupant> {
        riding_authority::controlling(g, vehicle, self)
    }

    /// Vanilla `handleMoveVehicle`'s acceptance of the sender's root.
    pub(in crate::game) fn accepts_move_vehicle(
        &self,
        g: &RidingGraph<ServerOccupant>,
        sender: ServerOccupant,
        last_vehicle: Option<ServerOccupant>,
    ) -> Option<ServerOccupant> {
        riding_authority::accepts_move_vehicle(g, sender, last_vehicle, self)
    }

    pub(in crate::game) fn can_simulate_server(
        &self,
        g: &RidingGraph<ServerOccupant>,
        o: ServerOccupant,
    ) -> bool {
        riding_authority::can_simulate_movement(g, o, Side::Server, self)
    }
}

impl ControlFacts<ServerOccupant> for ServerFacts<'_> {
    fn kind(&self, o: ServerOccupant) -> EntityTypeKey {
        match o {
            ServerOccupant::Player(_) => vt::PLAYER,
            ServerOccupant::Entity(key) => {
                self.store
                    .base(key)
                    .filter(|b| !b.is_removed())
                    .expect("kind is asked only about an admitted live entity")
                    .kind
            }
        }
    }

    fn is_player(&self, o: ServerOccupant) -> bool {
        o.player().is_some()
    }

    fn is_local_player(&self, _o: ServerOccupant) -> bool {
        false
    }

    fn is_mob(&self, o: ServerOccupant) -> bool {
        match o {
            ServerOccupant::Player(_) => false,
            ServerOccupant::Entity(key) => self
                .store
                .base(key)
                .filter(|b| !b.is_removed())
                .and_then(|b| kind_spec(b.kind))
                .is_some_and(|spec| spec.traits.is_mob),
        }
    }

    fn saddled(&self, o: ServerOccupant) -> bool {
        self.admitted(o) && self.ext.saddled(o)
    }

    fn no_ai(&self, o: ServerOccupant) -> bool {
        match o {
            ServerOccupant::Player(_) => false,
            ServerOccupant::Entity(key) => {
                self.store.is_live(key) && self.store.body(key).is_some_and(FamilyBody::no_ai)
            }
        }
    }

    fn can_control_vehicle(&self, o: ServerOccupant) -> bool {
        self.admitted(o) && self.ext.can_control_vehicle(o)
    }

    fn holding_carrot_on_a_stick(&self, o: ServerOccupant) -> bool {
        self.admitted(o) && self.ext.holding_carrot_on_a_stick(o)
    }

    fn holding_warped_fungus_on_a_stick(&self, o: ServerOccupant) -> bool {
        self.admitted(o) && self.ext.holding_warped_fungus_on_a_stick(o)
    }

    fn wearing_body_armor(&self, o: ServerOccupant) -> bool {
        self.admitted(o) && self.ext.wearing_body_armor(o)
    }

    fn on_still_timeout(&self, o: ServerOccupant) -> bool {
        self.admitted(o) && self.ext.on_still_timeout(o)
    }
}

impl MoveFacts<ServerOccupant> for ServerFacts<'_> {
    fn dead_or_dying(&self, o: ServerOccupant) -> bool {
        match o {
            ServerOccupant::Entity(key) => {
                self.store.is_live(key)
                    && self
                        .store
                        .body(key)
                        .is_some_and(FamilyBody::is_dead_or_dying)
            }
            ServerOccupant::Player(body) => {
                self.actors.mint_player_body(body.key) == Some(body)
                    && self.ext.player_dead_or_dying(body).unwrap_or_else(|| {
                        self.store
                            .player_body(body)
                            .is_some_and(PlayerSyncedBody::is_dead_or_dying)
                    })
            }
        }
    }
}
