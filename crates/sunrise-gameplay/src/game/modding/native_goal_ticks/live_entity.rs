//! Entity reads from mobs lent to an AI goal or target-change callback.
//!
//! These use the mob in hand or the disjoint live loan; a snapshot does not
//! carry these fields and must not be mistaken for a live entity.
use super::super::{
    native_entity_moves::facing, native_entity_sounds::hostile_species, native_entity_state::POSES,
    native_entity_state_common::max_air,
};
use super::{GoalCx, Resolved};
use mod_api::{EntityReadError, EntityRef, EntityTags, MobCategory};
use std::ops::ControlFlow;
use sunrise_sim::mobs::MobRead;
use sunrise_sim::store::base::BaseFlags;
#[cfg(test)]
use sunrise_sim::{mobs::Mob, store::base::EntityBase};

impl GoalCx<'_, '_> {
    pub(super) fn r_entity_tags(&self, entity: EntityRef) -> Option<EntityTags<'_>> {
        let read = self.entity_row(entity)?;
        self.w.goal_host?.mob_tags(read.mob, read.base)
    }

    pub(super) fn r_entity_name(&self, entity: EntityRef) -> Option<String> {
        let read = self.entity_row(entity)?;
        Some(self.w.goal_host?.mob_name(read, self.own(), self.w))
    }

    pub(super) fn r_entity_custom_name(
        &self,
        entity: EntityRef,
    ) -> Result<Option<mod_api::Text>, mod_api::TextFormError> {
        use sunrise_gameplay_common::game::api_values::TryIntoApi;
        // A snapshot carries no name, and an unavailable mob has none to read: neither is "unnamed".
        match self.resolve(entity) {
            Some(Resolved::Seen(_) | Resolved::Unavailable) => {
                Err(mod_api::TextFormError::Unavailable)
            }
            _ => self
                .entity_mob(entity)
                .and_then(|read| super::super::native_entity_data::mob_custom_name(read.synced))
                .try_into_api(),
        }
    }

    pub(super) fn r_entity_added_to_level(&self, entity: EntityRef) -> bool {
        match (self.w.goal_host, self.entity_row(entity)) {
            (Some(host), Some(read)) => host.mob_added_to_level(read.mob, read.base),
            _ => false,
        }
    }

    pub(super) fn r_entity_portal_cooldown(&self, entity: EntityRef) -> Option<i32> {
        let read = self.entity_row(entity)?;
        Some(self.w.goal_host?.mob_portal_cooldown(read.mob, read.base))
    }

    pub(super) fn r_entity_invulnerable_to_damage(
        &self,
        entity: EntityRef,
        damage_type: &str,
    ) -> Option<bool> {
        let read = self.entity_row(entity)?;
        Some(
            self.w
                .goal_host?
                .mob_invulnerable_to_damage(read, damage_type),
        )
    }
    pub(super) fn entity_row(&self, entity: EntityRef) -> Option<MobRead<'_>> {
        match self.resolve(entity)? {
            Resolved::Own => Some(self.own()),
            Resolved::Live(read) => Some(read),
            _ => None,
        }
    }

    pub(super) fn entity_mob(&self, entity: EntityRef) -> Option<MobRead<'_>> {
        self.entity_row(entity)
    }

    pub(super) fn r_entity_custom_name_visible(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.synced.name_visible())
    }

    pub(super) fn r_entity_classification(&self, entity: EntityRef) -> Option<MobCategory> {
        Some(match self.entity_mob(entity)?.mob.category() {
            "monster" => MobCategory::Monster,
            "creature" => MobCategory::Creature,
            "ambient" => MobCategory::Ambient,
            "axolotls" => MobCategory::Axolotls,
            "underground_water_creature" => MobCategory::UndergroundWaterCreature,
            "water_creature" => MobCategory::WaterCreature,
            "water_ambient" => MobCategory::WaterAmbient,
            _ => MobCategory::Misc,
        })
    }

    pub(super) fn r_entity_permanently_invulnerable(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.invulnerable())
    }

    pub(super) fn r_entity_invulnerable_time(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.mob.invulnerable_time)
    }

    pub(super) fn r_entity_damage_cooldown_time(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.mob.invulnerable)
    }

    pub(super) fn r_entity_invulnerable_to_piercing_weapon(
        &self,
        entity: EntityRef,
    ) -> Option<bool> {
        let read = self.entity_mob(entity)?;
        Some(read.mob.is_invulnerable(read.base))
    }

    pub(super) fn r_entity_no_physics(&self, entity: EntityRef) -> Option<bool> {
        self.entity_mob(entity).map(|read| read.no_physics())
    }

    pub(super) fn r_entity_spectator(&self, entity: EntityRef) -> Option<bool> {
        self.entity_mob(entity).map(|_| false)
    }

    pub(super) fn r_entity_is_shift_key_down(&self, entity: EntityRef) -> Option<bool> {
        self.entity_mob(entity).map(|_| false)
    }

    pub(super) fn r_entity_is_sprinting(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.synced.sprinting())
    }

    pub(super) fn r_entity_is_in_water(&self, entity: EntityRef) -> Option<bool> {
        Some(
            self.entity_mob(entity)?
                .base
                .flags
                .contains(BaseFlags::IN_WATER),
        )
    }

    pub(super) fn r_entity_is_in_lava(&self, entity: EntityRef) -> Option<bool> {
        Some(
            self.entity_mob(entity)?
                .base
                .flags
                .contains(BaseFlags::IN_LAVA),
        )
    }

    pub(super) fn r_entity_fire_immune(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.mob.fire_immune())
    }

    pub(super) fn r_entity_fire_ticks(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.fire_ticks())
    }

    pub(super) fn r_entity_air_supply(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.synced.air())
    }

    pub(super) fn r_entity_max_air_supply(&self, entity: EntityRef) -> Option<i32> {
        Some(max_air(Some(self.entity_mob(entity)?.mob.species())))
    }

    pub(super) fn r_entity_is_silent(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.synced.silent())
    }

    pub(super) fn r_entity_glowing(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.mob.has_glowing_tag)
    }

    pub(super) fn r_entity_no_gravity(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.synced.no_gravity())
    }

    pub(super) fn r_entity_ticks_frozen(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.synced.ticks_frozen())
    }

    pub(super) fn r_entity_tick_count(&self, entity: EntityRef) -> Option<i32> {
        Some(self.entity_mob(entity)?.tick_count() as i32)
    }

    pub(super) fn r_entity_is_invisible(&self, entity: EntityRef) -> Option<bool> {
        Some(self.entity_mob(entity)?.synced.invisible())
    }
    pub(super) fn r_entity_is_multipart(&self, entity: EntityRef) -> Option<bool> {
        self.entity_mob(entity).map(|_| false)
    }

    /// Goal visitors need an actual mob body, not a snapshot.
    pub(super) fn live_entity_for_read(
        &self,
        entity: EntityRef,
    ) -> Result<MobRead<'_>, EntityReadError> {
        match self.resolve(entity) {
            Some(Resolved::Own) => Ok(self.own()),
            Some(Resolved::Live(read)) => Ok(read),
            Some(Resolved::Player | Resolved::Seen(_) | Resolved::Dragon(_)) => {
                Err(EntityReadError::Unavailable)
            }
            Some(Resolved::Unavailable) | None => Err(EntityReadError::Stale),
        }
    }

    pub(super) fn r_entity_visit_parts(
        &self,
        entity: EntityRef,
        _visit: &mut dyn FnMut(EntityRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, EntityReadError> {
        self.live_entity_for_read(entity)?;
        Ok(ControlFlow::Continue(()))
    }

    pub(super) fn r_entity_dimensions(&self, entity: EntityRef) -> Option<[f64; 2]> {
        let read = self.entity_row(entity)?;
        let bounds = read.mob.bounds(read.base);
        use sunrise_core::geometry::Axis;
        Some([
            bounds.max(Axis::X) - bounds.min(Axis::X),
            bounds.max(Axis::Y) - bounds.min(Axis::Y),
        ])
    }
    pub(super) fn r_entity_direction(&self, entity: EntityRef) -> Option<&'static str> {
        Some(facing(self.entity_mob(entity)?.yaw()))
    }

    pub(super) fn r_entity_pose(&self, entity: EntityRef) -> Option<&'static str> {
        POSES
            .get(usize::from(sunrise_sim::mobs::sync::pose_id(
                self.entity_mob(entity)?.mob,
            )))
            .copied()
    }

    pub(super) fn r_entity_is_crouching(&self, entity: EntityRef) -> Option<bool> {
        Some(self.r_entity_pose(entity)? == "crouching")
    }

    pub(super) fn r_entity_view_vector(&self, entity: EntityRef) -> Option<[f64; 3]> {
        let read = self.entity_mob(entity)?;
        let v = sunrise_world::view_direction::view_vector(read.pitch(), read.yaw());
        Some([v.x, v.y, v.z])
    }

    pub(super) fn r_entity_up_vector(&self, entity: EntityRef) -> Option<[f64; 3]> {
        let read = self.entity_mob(entity)?;
        let v = sunrise_world::view_direction::view_vector(read.pitch() - 90.0, read.yaw());
        Some([v.x, v.y, v.z])
    }

    pub(super) fn r_entity_level(&self, entity: EntityRef) -> Option<mod_api::LevelRef> {
        self.entity_mob(entity)?;
        self.host.level(self.w.level.id())
    }

    pub(super) fn r_entity_vehicle(&self, entity: EntityRef) -> Option<EntityRef> {
        self.entity_mob(entity)?;
        let id = self.w.goal_host?.passenger_vehicle(entity.id().get())?;
        self.lookup_entity(id).or_else(|| self.host.entity(id))
    }

    pub(super) fn r_entity_is_passenger(&self, entity: EntityRef) -> Option<bool> {
        self.entity_mob(entity)?;
        Some(self.r_entity_vehicle(entity).is_some())
    }
    pub(super) fn r_entity_sound_source(&self, entity: EntityRef) -> Option<mod_api::SoundSource> {
        let mob = self.entity_mob(entity)?.mob;
        let evil = mob.species() == sunrise_sim::mobs::Species::Rabbit
            && mob.extra.variant == sunrise_sim::mobs::rabbit::EVIL;
        Some(if evil || hostile_species(mob.species()) {
            mod_api::SoundSource::Hostile
        } else {
            mod_api::SoundSource::Neutral
        })
    }

    pub(super) fn r_entity_leash_holder(&self, entity: EntityRef) -> Option<mod_api::LeashHolder> {
        let mob = self.entity_mob(entity)?.mob;
        if mob.extra.leash_pending.is_some() {
            return None;
        }
        use sunrise_sim::mobs::leash::Holder;
        Some(match mob.extra.leash {
            None => mod_api::LeashHolder::Unleashed,
            Some(Holder::Knot(pos)) => mod_api::LeashHolder::Knot(pos),
            Some(Holder::Mob(id) | Holder::Boat(id)) => mod_api::LeashHolder::Entity(
                self.lookup_entity(id).or_else(|| self.host.entity(id))?,
            ),
            Some(Holder::Player) => {
                let uuid = sunrise_sim::lan::playerdata::ints_uuid(mob.extra.leash_player?);
                mod_api::LeashHolder::Entity(self.lookup_player(uuid)?.body(self.host)?.entity())
            }
        })
    }

    pub(super) fn r_entity_pick(
        &self,
        entity: EntityRef,
        distance: f64,
        include_fluids: bool,
    ) -> Option<mod_api::ClipHit> {
        if !distance.is_finite() {
            return None;
        }
        let read = self.entity_row(entity)?;
        let (mob, base) = (read.mob, read.base);
        let from = [base.position().x, mob.eye_y(base), base.position().z];
        // LivingEntity.getViewYRot(1.0F) is head yaw, not body yaw.
        let v = sunrise_world::view_direction::view_vector(base.pitch, mob.head_yaw);
        let look = [v.x, v.y, v.z];
        let to = std::array::from_fn(|i| from[i] + look[i] * distance);
        let level = self.r_entity_level(entity)?;
        let fluids = if include_fluids {
            mod_api::ClipFluid::Any
        } else {
            mod_api::ClipFluid::None
        };
        match mod_api::__private::backend_read(self.host, |backend| {
            backend.level_clip(
                level,
                from,
                to,
                mod_api::ClipBlock::Outline,
                fluids,
                mod_api::CollisionContext::Empty,
            )
        })? {
            Ok(mod_api::ClipOutcome::Hit(hit)) => Some(hit),
            Ok(mod_api::ClipOutcome::Miss) => {
                Some(sunrise_gameplay_common::game::native_entity_refs_common::miss_hit(from, to))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
pub(in crate::game) fn test_goal_pick(
    game: &crate::game::ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    mob: &mut Mob,
    base: &mut EntityBase,
    synced: sunrise_sim::mobs::MobSyncedRef<'_>,
    entity: EntityRef,
    distance: f64,
    include_fluids: bool,
) -> Option<mod_api::ClipHit> {
    use sunrise_gameplay_common::game::SideGame as _;
    let at = game.at_ref(lp);
    let mut world = at.mob_world_base(&[]);
    world.goal_host = Some(&at);
    let context = GoalCx {
        m: mob,
        base,
        synced,
        w: &world,
        host: &at,
    };
    entity.pick(&context, distance, include_fluids)
}
