//! Shared server damage for dropped items.
use super::commands::Target;
use sunrise_core::geometry::Vec3;
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    entities::ItemEntity,
    health::HurtSource,
    mobs::Who,
    store::{key::EntityKey, occupant::ServerOccupant},
};
use sunrise_world::damage_source::DamageTypeId;

impl crate::game::ServerGame<'_> {
    /// `ItemEntity.hurtServer`: the item branch reached by `DamageCommand.damage`.
    pub fn hurt_item_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        amount: f32,
        damage_type: &str,
        direct: Option<Target>,
        causing: Option<Target>,
        position: Option<[f64; 3]>,
    ) -> bool {
        let Some(key) = item_entity_key(lp, id) else {
            return false;
        };
        let Some(at) = lp.common.lv.store.base(key).map(|base| base.position()) else {
            return false;
        };
        let Some(mut item) = lp.common.lv.bodies.items.remove(key) else {
            return false;
        };
        let hurt = self.hurt_lent_item_entity(
            lp,
            &mut item,
            (id, at),
            amount,
            damage_type,
            direct,
            causing,
            position,
        );
        let destroyed = item.health <= 0;
        lp.common.lv.bodies.items.insert(key, item);
        if destroyed {
            let pending = self
                .server
                .item_destroyed_damage
                .take_if(|(destroyed_id, _)| *destroyed_id == id)
                .map(|(_, ty)| ty);
            match pending {
                None => {
                    self.discard_item_body(lp, key, "killed");
                }
                Some(ty) => {
                    let contents = if lp.common.lv.bodies.items.contains(key) {
                        self.destroy_item_entity_drops(lp, key, &ty)
                    } else {
                        Vec::new()
                    };
                    self.discard_item_body(lp, key, "killed");
                    self.spawn_destroyed_contents(
                        lp,
                        contents.into_iter().map(|stack| (stack, at)).collect(),
                    );
                }
            }
        }
        hurt
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn hurt_lent_item_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        item: &mut ItemEntity,
        (id, at): (u32, Vec3),
        amount: f32,
        damage_type: &str,
        direct: Option<Target>,
        causing: Option<Target>,
        position: Option<[f64; 3]>,
    ) -> bool {
        if item.health <= 0 || !amount.is_finite() || amount < 0.0 {
            return false;
        }
        let entity_id = |target| match target {
            Some(Target::Player) => self.own_entity_id(lp),
            Some(Target::Guest(conn)) => self.command_guest(conn).map_or(0, |g| g.entity_id),
            Some(target) => sunrise_gameplay_common::game::commands_common::target_id(target)
                .map_or(0, |id| id as i32),
            None => 0,
        };
        let causing_id = entity_id(causing);
        let source = HurtSource {
            damage_type,
            causing: causing_id,
            direct: entity_id(direct),
            position,
            direct_type: None,
        };
        if self.item_damage_kind(lp, id, source, causing).is_none()
            || !self.item_stack_takes_damage(&item.stack, damage_type)
        {
            return false;
        }
        mark_item_hurt(item, amount);
        if let Some(key) = item_entity_key(lp, id) {
            self.edit_server(lp)
                .request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
        }
        self.post_item_damage(lp, at, causing);
        if item.health <= 0 {
            if mod_api::__private::item_listens(mod_api::HookId::ItemDestroyed, &item.stack.item) {
                self.server.item_destroyed_damage = Some((id, damage_type.to_owned()));
            } else {
                let contents = item.hurt(self.common.res.items(), 0).unwrap_or_default();
                if let Some(key) = item_entity_key(lp, id) {
                    self.assign_item_stack(lp, key, &item.stack);
                }
                self.spawn_destroyed_contents(
                    lp,
                    contents.into_iter().map(|stack| (stack, at)).collect(),
                );
            }
        }
        true
    }

    fn item_damage_kind(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        source: HurtSource<'_>,
        causing: Option<Target>,
    ) -> Option<DamageTypeId> {
        let damage_type = source.damage_type;
        let kind = self.common.health_resources.damage.id(damage_type)?;
        let vanilla = self.resident_item_or_orb_immune(
            lp,
            id,
            "minecraft:item",
            kind,
            self.creative_source_of(lp, causing),
        );
        if crate::game::server_side::entity_server::damage_level_of!(lp;
            self,
            lp.pl.combat.0.attack(),
            no_push,
            None
        )
        .invulnerability_check(
            sunrise_sim::health::Hurting::Entity(id as i32, "minecraft:item", source),
            vanilla,
        ) || !self
            .common
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::MOB_GRIEFING)
            && matches!(causing, Some(Target::Mob(_)))
        {
            return None;
        }
        Some(kind)
    }

    /// The dropped item's `ItemStack.canBeHurtBy` for the source that hit it,
    /// including the item's default `minecraft:damage_resistant` component.
    /// Fire-tagged sources do not also ask `minecraft:in_fire`.
    fn item_stack_takes_damage(&self, stack: &ItemStack, damage_type: &str) -> bool {
        self.stack_can_be_hurt_by(stack, damage_type) != Some(false)
    }

    fn post_item_damage(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
        causing: Option<Target>,
    ) {
        self.sculk_prepare(lp);
        let who = match causing {
            Some(Target::Player) => Some(Who::Player),
            Some(Target::Mob(id)) => Some(Who::Mob(id)),
            _ => None,
        };
        let context = self.who_context(lp, who, None);
        self.post_game_event(lp, "minecraft:entity_damage", [at.x, at.y, at.z], context);
    }
}

fn item_entity_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    match lp.common.lv.store.by_id(mod_api::EntityId::new(id)?)? {
        ServerOccupant::Entity(key) => Some(key),
        ServerOccupant::Player(_) => None,
    }
}

fn mark_item_hurt(item: &mut ItemEntity, amount: f32) {
    // Java subtracts in float before truncating to int, including fractions
    // and accepted zero-damage hits.
    item.health = (item.health as f32 - amount) as i32;
    item.request_sync(sunrise_sim::store::entity_store::SyncBits::NEEDS);
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_components::NativeComponentsGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
