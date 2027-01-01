use crate::game::ServerGame;
use sunrise_sim::mobs::Who;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::synced::types::SlotComponent;

impl ServerGame<'_> {
    /// A named name tag names the mob under the crosshair.
    pub(in crate::game::server_side) fn name_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> bool {
        // `NameTagItem`: the mob takes the tag's `custom_name` component, style and all.
        let Some((name, component)) = self
            .common
            .held(&lp.common)
            .filter(|h| &*h.item == "minecraft:name_tag")
            .and_then(|h| {
                let component = h.data()?.other("minecraft:custom_name")?.clone();
                Some((h.custom_name()?, component))
            })
        else {
            return false;
        };
        let lv = &lp.common.lv;
        let Some(base) = lv.store.base(key) else {
            return false;
        };
        let (entity_id, position) = (base.id.get(), base.position());
        let Some(alive) =
            sunrise_sim::mobs::mob_read(&lv.bodies.mobs, &lv.store, key).map(|r| r.synced.alive())
        else {
            return false;
        };
        if !alive {
            return false;
        }
        let entity_name = name;
        let Some(()) = self.with_mob_turn(lp, key, |t| {
            t.synced.set_custom_name(Some(SlotComponent(component)));
            t.mob.persistent = true;
        }) else {
            return false;
        };
        let at = [position.x, position.y, position.z];
        // itemStack.shrink(1); `Player.interactOn` puts a creative player's
        // count back, which `consume_held` skips for them.
        self.consume_held(lp);
        // `Mob.interact`: the tag consumed the use, so
        // `gameEvent(GameEvent.ENTITY_INTERACT, player)` at the mob.
        let ctx = self.who_context(lp, Some(Who::Player), None);
        self.post_game_event(lp, "minecraft:entity_interact", at, ctx);
        self.swing_arm(lp);
        if let (Some(player), Some(player_name)) = (
            self.server.players.actor_uuid(),
            self.server.players.actor_name().map(str::to_owned),
        ) {
            self.native_player_name_entity(lp, player, &player_name, entity_id, &entity_name);
        }
        true
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
