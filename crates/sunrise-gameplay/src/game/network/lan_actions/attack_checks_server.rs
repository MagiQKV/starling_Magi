use crate::game::server_side::lan_crafting::NO_RECORD;
use crate::game::server_side::players::ServerPlayersRef;
use sunrise_gameplay_common::game::lan_actions::attack_checks::arrow_attackable;
use sunrise_protocol::text::translatable;
use sunrise_sim::lan::GuestRead;

impl crate::game::ServerGame<'_> {
    /// Whether a guest's attack on entity `id` ends before `Player.attack` (handleAttack).
    /// The guest who attacks an `ItemEntity`, an `ExperienceOrb`, themselves or an
    /// `AbstractArrow` that is not `isAttackable` is disconnected with
    /// `multiplayer.disconnect.invalid_entity_attacked`.
    pub(in crate::game::server_side) fn guest_attack_stops(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        gi: usize,
        id: i32,
    ) -> bool {
        use crate::game::commands::Target;
        let Some(host) = self.server.lan.as_ref() else {
            return true;
        };
        if !self.guest_in_place(lp, gi) {
            return true;
        }
        let guest = &host.hub.guests[gi];
        let conn = guest.conn;
        let (own_bounds, client_loaded) = {
            let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
            let read = GuestRead::of(guest, &players).expect(NO_RECORD);
            (
                (guest.entity_id == id).then(|| read.bounds()),
                read.client_loaded(),
            )
        };
        let target = if let Some(own) = own_bounds {
            Some(own)
        } else {
            self.level_entity(lp, id).and_then(|target| {
                let refused = match target {
                    Target::Item(_) | Target::Orb(_) => true,
                    Target::Projectile(_) | Target::Trident(_) => {
                        !self.arrow_attackable(&self.target_type(lp, target))?
                    }
                    _ => false,
                };
                refused
                    .then(|| self.selector_target_bounds(lp, target))
                    .flatten()
            })
        };
        let Some(target) = target else {
            return false;
        };
        if !client_loaded
            || !self.inside_border(lp, &target)
            || self.as_player_at(lp, gi, conn, |g, lp| {
                g.within_attack_range(&mut lp.common, &target) && !g.holds_piercing_weapon(lp)
            }) != Ok(true)
        {
            return true;
        }
        let host = self.server.lan.as_mut().unwrap();
        let name = host.hub.guests[gi].name.clone();
        host.hub.kick(
            conn,
            translatable("multiplayer.disconnect.invalid_entity_attacked", &[]),
        );
        log::warn!("Player {name} tried to attack an invalid entity");
        true
    }

    /// Whether guest `gi` is in the turn's level and has not left: a connected guest here,
    /// or a fake placed in it.
    pub(in crate::game) fn guest_in_place(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        gi: usize,
    ) -> bool {
        let Some(host) = self.server.lan.as_ref() else {
            return false;
        };
        let guest = &host.hub.guests[gi];
        let present = host.hub.here(lp.lv.hub_level(), guest)
            || (guest.is_fake() && guest.placed && guest.dimension == lp.common.lv.dim().id());
        present && guest.left_reason.is_empty()
    }

    /// `Player.cannotAttack`'s `Entity.isAttackable` for entity `id`: false for an
    /// `ItemEntity`, an `ExperienceOrb`, a `FallingBlockEntity`, an `EyeOfEnder`, a
    /// `FireworkRocketEntity` and an `AbstractArrow` that is not attackable, where
    /// `Player.attack` ends before anything.
    pub(super) fn cannot_attack(&self, lp: &crate::game::server_side::ServerTurn, id: i32) -> bool {
        let level = &lp.common.lv;
        if level.bodies.falling.iter().any(|(key, _)| {
            level
                .store
                .base(key)
                .is_some_and(|base| base.id.get() as i32 == id)
        }) {
            return true;
        }
        let Some(target) = self.level_entity(lp, id) else {
            return false;
        };
        let kind = self.target_type(lp, target);
        match kind.as_str() {
            "minecraft:item"
            | "minecraft:experience_orb"
            | "minecraft:eye_of_ender"
            | "minecraft:firework_rocket" => true,
            _ => self.arrow_attackable(&kind) == Some(false),
        }
    }

    /// `AbstractArrow.isAttackable` for an entity of type `kind`, None for a type that is no
    /// arrow (an arrow, a spectral arrow or a trident).
    fn arrow_attackable(&self, kind: &str) -> Option<bool> {
        sunrise_gameplay_common::game::lan_actions::attack_checks::arrow_kind_attackable(
            kind,
            || {
                let sync = self.server.lan.as_ref()?.hub.lan.shared.sync();
                Some(arrow_attackable(
                    &sync.tags,
                    sync.id("minecraft:entity_type", kind),
                ))
            },
        )
    }
    /// The main-hand stack has `minecraft:piercing_weapon` (a spear's).
    pub(in crate::game::server_side) fn holds_piercing_weapon(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> bool {
        self.common.held(&lp.common).is_some_and(|stack| {
            self.common
                .pack
                .item_models
                .components_view(&sunrise_sim::item_models::stack_view(stack))
                .contains_key("minecraft:piercing_weapon")
        })
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
