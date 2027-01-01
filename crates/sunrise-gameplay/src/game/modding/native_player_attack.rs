//! A player's attack strength for native server mods, through a `PlayerRef`:
//! `Player.getAttackStrengthScale(partial)`, the charge `Player.attack` reads
//! at its start (`attack_entity` fires before that, and before the swing
//! resets the ticker). Reads return None for a stale handle or a player who
//! isn't online here; a resting guest reads its saved body.
use crate::game::ServerGame;
use crate::game::server_side::lan_actions_server::Struck;
use crate::game::server_side::player_resolve::PlayerView;
use mod_api::{ActionRefused, AttackRefused, EntityRef, PlayerRef};
use sunrise_gameplay_common::game::native_server::Acting;
use sunrise_sim::attack_strength::{BASE_ATTACK_SPEED, delay};

impl ServerGame<'_> {
    /// `Player.getAttackStrengthScale(partial)` for `player`.
    /// Returns `None` for a non-finite partial tick; finite partials are not restricted.
    pub(in crate::game) fn player_attack_strength_scale(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
        partial: f32,
    ) -> Option<f32> {
        if !partial.is_finite() {
            return None;
        }
        let view = self.player_handle_view(lp, player)?;
        if self.player_in_turn(view.key()) {
            return self.attack_strength_scale_at(lp, partial);
        }
        let (ticks, speed) = self.parked_attack_charge(&view)?;
        Some(((ticks as f32 + partial) / delay(speed)).clamp(0.0, 1.0))
    }

    /// `Player.getCurrentItemAttackStrengthDelay()` for `player` on the server (#5691).
    pub(in crate::game) fn player_current_item_attack_strength_delay(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<f32> {
        let view = self.player_handle_view(lp, player)?;
        Some(delay(if self.player_in_turn(view.key()) {
            self.main_hand_attack_speed(lp)
        } else {
            self.parked_attack_charge(&view)?.1
        }))
    }

    /// `LivingEntity.attackStrengthTicker` of a server's player: the one in place, or a guest's
    /// between its turns.
    pub(in crate::game) fn player_attack_strength_ticker(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Option<i32> {
        if !self.common.is_logical_server() {
            return None;
        }
        let view = self.player_handle_view(lp, player)?;
        Some(if self.player_in_turn(view.key()) {
            lp.pl.attack_ticks
        } else {
            self.parked_attack_charge(&view)?.0
        })
    }

    /// Sets a server's player's `LivingEntity.attackStrengthTicker`, dead or alive, as given.
    pub(in crate::game) fn player_set_attack_strength_ticker(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        ticks: i32,
    ) -> bool {
        if let Some((_, record)) = self.suspended_record_mut(lp, player) {
            record.server.attack_ticks = ticks;
            return true;
        }
        self.native_as_resident_player(lp, player, |_game, lp| lp.pl.attack_ticks = ticks)
    }

    /// `Player.attack(target)` for a connected or fake player, from its start and without the
    /// packet's checks or swing ([`ServerGame::guest_player_attack`]). True once it ran past
    /// `cannotAttack`.
    pub(in crate::game) fn player_attack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        target: EntityRef,
    ) -> Result<bool, AttackRefused> {
        let epoch = self.common.native_lifecycle.epoch();
        let (true, Some(key), Some(body)) = (
            self.common.is_logical_server() && epoch == Some(target.epoch()),
            self.server_player_key(lp, player),
            self.server_player_body(lp, player),
        ) else {
            return Err(AttackRefused::Stale);
        };
        let me = body.entity();
        let found = self.server.lan.as_ref().and_then(|host| {
            let guest = self.player_key_row(key)?;
            let gi = host.hub.guests.connection_index(guest.conn)?;
            (guest.placed && guest.left_reason.is_empty()).then_some((gi, guest.conn))
        });
        let Some((gi, conn)) = found else {
            // Not in the hub's list as itself: the player whose turn runs now, or gone.
            return Err(match self.player_handle_view(lp, player) {
                Some(_) => AttackRefused::Busy,
                None => AttackRefused::Stale,
            });
        };
        if self.server.players.in_player_action()
            || !(self.common.transactions.is_empty() || self.in_level_tick_boundary_alone())
            || self.server.fake_action.0.acting()
        {
            return Err(AttackRefused::Busy);
        }
        let (Some(from), Some(to)) = (self.entity_level(lp, me), self.entity_level(lp, target))
        else {
            return Err(AttackRefused::Stale);
        };
        if from != to || !self.guest_in_place(lp, gi) {
            return Err(AttackRefused::OtherLevel);
        }
        if target.id() == me.id() {
            return Err(AttackRefused::Unsupported);
        }
        let id = target.wire_id();
        // As a fake player's `perform_action`, beside a level tick listener's transaction.
        let struck = self.beside_listener_journal(lp, |game, lp| {
            let _acting = Acting::start_unswung(&game.server.fake_action.0);
            game.guest_player_attack(lp, conn, gi, id, false)
        });
        match struck {
            Ok(struck) => Ok(struck != Struck::Stopped),
            // No body Sunrise strikes along the player's aim.
            Err(ActionRefused::InvalidTarget) => Err(AttackRefused::Unsupported),
            Err(_) => Err(AttackRefused::Stale),
        }
    }

    /// `guest_attack_charge` of the guest row `view` is.
    fn parked_attack_charge(&self, view: &PlayerView<'_>) -> Option<(i32, f64)> {
        self.guest_attack_charge(self.parked_guest_read(self.player_key_row(view.key())?))
    }

    /// A guest between turns: its attack ticker and its attack speed with the main-hand item of
    /// its last tick.
    fn guest_attack_charge(&self, guest: sunrise_sim::lan::GuestRead<'_>) -> Option<(i32, f64)> {
        let (ticks, item) = self
            .server
            .players
            .get(guest.row.player)
            .map_or((0, None), |play| (play.attack_ticks(), play.attack_item()));
        Some((ticks, guest_attack_speed(self, guest, item)))
    }
}

/// `Game.main_hand_attack_speed` for a guest between turns: its saved body's
/// attack speed base, the main-hand item of its last tick, and its effects'
/// modifiers.
fn guest_attack_speed(
    game: &crate::game::ServerGame<'_>,
    guest: sunrise_sim::lan::GuestRead<'_>,
    item: Option<&str>,
) -> f64 {
    let base = guest
        .body
        .body
        .motion()
        .and_then(|player| {
            let key = player.attributes.key("minecraft:attack_speed")?;
            let handle = player.attributes.lookup(Some(&key))?;
            player
                .attributes
                .instance(&handle)
                .ok()
                .map(|value| value.base_value())
        })
        .unwrap_or(BASE_ATTACK_SPEED);
    let value = base
        + item
            .and_then(|id| game.items().get(id))
            .map_or(0.0, |info| f64::from(info.attack_speed));
    game.sanitize_attack_speed(
        guest
            .progress
            .effects
            .modifiers()
            .into_iter()
            .filter(|modifier| modifier.0 == "minecraft:attack_speed")
            .fold(value, |value, modifier| value * (1.0 + modifier.2)),
    )
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_gameplay_common::game::tables::GameItems as _;

#[cfg(test)]
pub(in crate::game) mod tests {
    use super::ServerGame;
    use mod_api::{EntityId, EntityRef, Incarnation};
    use sunrise_gameplay_common::game::SideGame as _;
    use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
    use sunrise_items::items::ItemStack;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };

    /// A zombie `id` standing at `at`, and its handle.
    pub(in crate::game) fn zombie(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        at: [f64; 3],
    ) -> EntityRef {
        let kind = game
            .common
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let [x, y, z] = at;
        let mob = sunrise_sim::mobs::Mob::new(kind, 0.0);
        let base = EntityBase::new(
            EntityId::new(id).expect("non-zero entity id"),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            sunrise_core::geometry::Vec3::new(x, y, z),
            DEFAULT_MAX_AIR,
        );
        game.admit_new_mob(lp, base, ColdBase::new(), mob);
        EntityRef::new(
            game.common.native_lifecycle.epoch().unwrap(),
            EntityId::new(id).expect("non-zero entity id"),
            Incarnation::ENTITY,
        )
    }

    fn mob(lp: &crate::game::server_side::ServerTurn, id: u32) -> sunrise_sim::mobs::MobRead<'_> {
        crate::game::native_mob_refs::mob_read_row(lp, id).unwrap()
    }

    /// A connected player's `attack` on a zombie, holding a Knockback II, Fire Aspect diamond
    /// sword while falling, at full charge: `Player.attack`'s critical hit (7 x 1.5 through the
    /// zombie's 2 armour), Fire Aspect's 4 seconds of fire, the push along the player's facing
    /// (+z at yaw 0), one point of durability, and the ticker reset, with no swing, which is
    /// the packet's.
    #[test]
    #[ignore = "daily"]
    fn a_mods_attack_runs_player_attack_with_its_crit_enchantments_and_durability_unswung() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::native_server::fake_action_tests::fake;
        use sunrise_gameplay_common::game::test_fixtures::run_fresh_cases;
        if run_fresh_cases(
            "game::server_side::native_player_attack::tests::a_mods_attack_runs_player_attack_with_its_crit_enchantments_and_durability_unswung",
            "SUNRISE_PLAYER_ATTACK_CASE",
            &["attack"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (_, _, conn) = fake(game, lp, None, 0);
                let player = game.player(lp, 1).unwrap();
                let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
                sword.enchant("minecraft:knockback", 2);
                sword.enchant("minecraft:fire_aspect", 1);
                let host = game.server.lan.as_ref().unwrap();
                let key = host.hub.guest(conn).unwrap().player;
                let record = game.server.players.get_mut(key).unwrap();
                record.body_parts().body.set_on_ground(false);
                let record = record.parts();
                let slot = *record.selected;
                record.items.inventory[slot] = Some(sword);
                game.as_player(lp, conn, |g, lp| {
                    g.put_equipment_modifiers(lp);
                    lp.common.pl.player.as_mut().unwrap().fall_distance = 1.0;
                })
                .unwrap();
                let target = zombie(game, lp, 5000, [0.5, 64.0, 2.0]);
                assert!(player.set_attack_strength_ticker(&mut game.at(lp), 100));
                assert_eq!(player.attack(&mut game.at(lp), target), Ok(true));
                let damage = 7.0_f32 * 1.5;
                let armor = (2.0_f32 - damage / 2.0).max(2.0 * 0.2);
                let zombie = mob(lp, 5000);
                assert_eq!(zombie.synced.health(), 20.0 - damage * (1.0 - armor / 25.0));
                assert_eq!(zombie.base.fire_ticks, 80);
                assert!(zombie.base.velocity.z > 0.0 && zombie.base.velocity.x == 0.0);
                let guest = game.server.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                let record = game.server.players.get(guest.player).unwrap().view();
                assert_eq!(
                    record.items.inventory[record.selected]
                        .as_ref()
                        .unwrap()
                        .damage,
                    1
                );
                assert_eq!(player.attack_strength_ticker(&game.at_ref(lp)), Some(0));
                assert_eq!(
                    game.as_player(lp, conn, |_, lp| lp.common.pl.swing.current.is_none()),
                    Some(true)
                );
            });
        });
    }

    /// One gesture striking two zombies: the ticker read once, set back to that value before
    /// the second `attack`, gives both the same partial charge, `7 * (0.2 + c * c * 0.8)` with
    /// `c = (5 + 0.5) / delay` for a diamond sword; each attack resets it. Any value is kept as
    /// given, a negative one too.
    #[test]
    #[ignore = "daily"]
    fn the_ticker_set_back_between_two_attacks_gives_both_the_same_charge() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::native_server::fake_action_tests::fake;
        use sunrise_gameplay_common::game::test_fixtures::run_fresh_cases;
        if run_fresh_cases(
            "game::server_side::native_player_attack::tests::the_ticker_set_back_between_two_attacks_gives_both_the_same_charge",
            "SUNRISE_PLAYER_TICKER_CASE",
            &["ticker"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                let (_, _, conn) = fake(game, lp, Some("minecraft:diamond_sword"), 0);
                let player = game.player(lp, 1).unwrap();
                game.as_player(lp, conn, |g, lp| g.put_equipment_modifiers(lp))
                    .unwrap();
                assert!(player.set_attack_strength_ticker(&mut game.at(lp), -7));
                assert_eq!(player.attack_strength_ticker(&game.at_ref(lp)), Some(-7));
                assert!(player.set_attack_strength_ticker(&mut game.at(lp), 5));
                let swing = player.attack_strength_ticker(&game.at_ref(lp)).unwrap();
                assert_eq!(swing, 5);
                let first = zombie(game, lp, 5000, [2.0, 64.0, 0.5]);
                let second = zombie(game, lp, 5001, [-1.5, 64.0, 0.5]);
                assert_eq!(player.attack(&mut game.at(lp), first), Ok(true));
                assert_eq!(player.attack_strength_ticker(&game.at_ref(lp)), Some(0));
                assert!(player.set_attack_strength_ticker(&mut game.at(lp), swing));
                assert_eq!(player.attack(&mut game.at(lp), second), Ok(true));
                // Diamond sword: 4 + (-2.4f32) attack speed; Player.attack samples the ticker at 0.5.
                let delay = (1.0 / (4.0 + f64::from(-2.4f32)) * 20.0) as f32;
                let charge = (5.0 + 0.5) / delay;
                let damage = 7.0 * (0.2 + charge * charge * 0.8);
                let armor = (2.0_f32 - damage / 2.0).max(2.0 * 0.2);
                let hurt = 20.0 - damage * (1.0 - armor / 25.0);
                assert_eq!(
                    (mob(lp, 5000).synced.health(), mob(lp, 5001).synced.health()),
                    (hurt, hurt)
                );
            });
        });
    }
}
