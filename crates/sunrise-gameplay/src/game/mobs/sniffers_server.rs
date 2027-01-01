use crate::game::ServerGame;
use sunrise_core::random::RandomSource;
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::{Mob, Species, Who, sniffer};
use sunrise_sim::store::{base::EntityBase, key::EntityKey};

impl ServerGame<'_> {
    /// A snifflet where the egg was.
    pub(in crate::game) fn hatch_sniffer(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) {
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ];
        if let Some(id) = self.spawn_mob_raw(lp, "minecraft:sniffer", at, true)
            && let Some(key) = self.mob_key_by_id(lp, id)
            && let Some(mut base) = lp.common.lv.store.base(key).copied()
            && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
        {
            m.extra.age = sniffer::BABY_START_AGE;
            let yaw = lp.common.lv.world.random.get_mut().next_float() * 360.0 - 180.0;
            m.body_yaw = yaw;
            m.head_yaw = yaw;
            base.yaw = yaw;
            self.commit_base(lp, key, &base);
            self.lan_add_joined(lp, key);
        }
    }
    /// The egg item at the parent (`Sniffer.spawnChildFromBreeding`).
    pub fn lay_sniffer_egg(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        _m: &Mob,
        base: &EntityBase,
    ) {
        let at = base.position().components();
        // new ItemEntity(level, x, y, z, stack): the push is the item's own random's.
        self.spawn_item_own(lp, ItemStack::new("minecraft:sniffer_egg", 1), at, 10);
    }
    /// The sniffer's server-side digging effects: entity event 63 and `entity_action` vibrations.
    pub fn tick_sniffer_server(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        assert!(
            self.is_logical_server(),
            "tick_sniffer_server called on Client role"
        );
        let mut players = self.server.level_players_scratch.take();
        self.fill_level_players(lp, &mut players);
        if players.is_empty() {
            self.server.level_players_scratch.set(players);
            return;
        }
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let sniffers: Vec<EntityKey> = lp.common.lv.bodies.mobs.species_keys(Species::Sniffer);
            for key in sniffers {
                let lv = &lp.common.lv;
                let (Some(m), Some(base), Some(synced)) = (
                    lv.bodies.mobs.get(key),
                    lv.store.base(key),
                    sunrise_sim::mobs::mob_synced_ref(&lv.store, key),
                ) else {
                    continue;
                };
                let pos = base.position();
                if !synced.alive()
                    || !players
                        .iter()
                        .any(|p| pos.distance_squared(p.position) <= 32.0 * 32.0)
                    || !sniffer::digging(m)
                {
                    continue;
                }
                let id = base.id.get();
                let at = pos.components();
                let age = base.tick_count;
                if let Some(ms) = m.anim.states[3].millis(age as f32)
                    && ms == 0
                {
                    // Sniffer.onDiggingStart: broadcast entity event 63.
                    self.lan_entity_event(lp, id as i32, 63, at);
                }
                // GameEvent.ENTITY_ACTION for the whole dig, outside the dust window.
                if age.is_multiple_of(10) {
                    let lv = &lp.common.lv;
                    let (Some(m), Some(base)) = (lv.bodies.mobs.get(key), lv.store.base(key))
                    else {
                        continue;
                    };
                    let head = sniffer::head_block(m, base);
                    self.post_block_game_event(
                        lp,
                        "minecraft:entity_action",
                        head,
                        Some(Who::Mob(id)),
                        None,
                    );
                }
            }
        }));
        players.clear();
        self.server.level_players_scratch.set(players);
        if let Err(payload) = out {
            std::panic::resume_unwind(payload);
        }
    }
}
