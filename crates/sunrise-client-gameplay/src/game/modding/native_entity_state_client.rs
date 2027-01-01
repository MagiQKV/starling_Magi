//! Client-side entity state reads and client fire-immunity writes.
use super::commands_common::Target;
use mod_api::{EntityRef, EntityTypeKey, MobCategory};
use sunrise_gameplay_common::game::entity_ids::wire_entity_id;
use sunrise_gameplay_common::game::entity_sizes_common::synced_pose;
use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;
use sunrise_gameplay_common::game::general::general_type_catalog;
use sunrise_gameplay_common::game::native_components::NativeComponentsGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_base::BuiltinKind;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_gameplay_common::game::native_entity_state_common::{
    Body, NativeEntityStateCommonGameExt1 as _,
};
use sunrise_sim::pose::Pose;
use sunrise_sim::store::key::EntityKey;

/// `Pose`'s serialized names by id (`Pose.STANDING` is 0).
const POSES: [&str; 18] = [
    "standing",
    "fall_flying",
    "sleeping",
    "swimming",
    "spin_attack",
    "crouching",
    "long_jumping",
    "dying",
    "croaking",
    "using_tongue",
    "sitting",
    "roaring",
    "sniffing",
    "emerging",
    "digging",
    "sliding",
    "shooting",
    "inhaling",
];

/// A player's pose as `Pose` names it.
fn player_pose(pose: Pose) -> &'static str {
    match pose {
        Pose::Standing => "standing",
        Pose::Crouching => "crouching",
        Pose::Swimming => "swimming",
        Pose::FallFlying => "fall_flying",
        Pose::SpinAttack => "spin_attack",
        Pose::Sleeping => "sleeping",
    }
}

impl crate::game::ClientGame<'_> {
    /// The replica a handle names, unless the store marks it removed.
    fn client_live_key(&self, entity: EntityRef) -> Option<EntityKey> {
        let key = self.client_entity_key(entity)?;
        (!self.client.replica_store.base(key)?.is_removed()).then_some(key)
    }

    pub(in crate::game) fn client_entity_body_fire_facts(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
        target: Target,
    ) -> Option<(i32, bool, Option<BuiltinKind>)> {
        use sunrise_sim::projectiles::ProjectileKind;

        let _common = &self.common;
        let key = self.client_entity_key(entity);
        let base_fire = || Some(self.client.replica_store.base(key?)?.fire_ticks);
        let (ticks, immune, kind) = match target {
            Target::Player => {
                let player = lp.common.pl.player.as_ref()?;
                (player.fire_ticks, player.mod_fire_immune, None)
            }
            Target::Guest(_) => return None,
            Target::Mob(_) => {
                let mob = lp.common.lv.bodies.mobs.get(key?)?;
                (base_fire()?, mob.fire_immune(), None)
            }
            Target::Stand(_) => {
                let stand = lp.common.lv.bodies.armor_stands.get(key?)?;
                (base_fire()?, stand.mod_fire_immune, None)
            }
            Target::Item(_) => {
                let item = lp.common.lv.bodies.items.get(key?)?;
                let immune =
                    self.stack_can_be_hurt_by(&item.stack, "minecraft:in_fire") == Some(false);
                (base_fire()?, immune, None)
            }
            Target::Orb(_) => (base_fire()?, false, None),
            Target::Boat(_) => (base_fire()?, false, None),
            Target::Projectile(_) => {
                let shot = lp.common.lv.bodies.projectiles.get(key?)?;
                let kind = match shot.kind {
                    ProjectileKind::WitherSkull { .. } => Some(BuiltinKind::WitherSkull),
                    ProjectileKind::ShulkerBullet { .. } => Some(BuiltinKind::ShulkerBullet),
                    _ => None,
                };
                let ticks = match shot.arrow.as_ref() {
                    Some(arrow) => arrow.fire_ticks,
                    None => base_fire()?,
                };
                (ticks, false, kind)
            }
            Target::Trident(_) => (base_fire()?, false, None),
            Target::Falling(_) => (base_fire()?, false, None),
            Target::Crystal(_) => (base_fire()?, false, Some(BuiltinKind::EndCrystal)),
            Target::Bolt(_) => (base_fire()?, false, None),
            Target::Fangs(_) => (base_fire()?, false, None),
            Target::Dragon(_) | Target::DragonPart(_) => (0, false, Some(BuiltinKind::EnderDragon)),
            Target::Cloud(_) => (0, false, Some(BuiltinKind::AreaEffectCloud)),
            Target::Tnt(_) => (0, false, Some(BuiltinKind::Tnt)),
            Target::General(_) => {
                let row = self
                    .client
                    .remote
                    .as_ref()?
                    .general
                    .rows
                    .get(&(entity.id().get() as i32))?;
                (0, general_type_catalog().fire_immune(row.type_slot), None)
            }
            _ => (0, false, None),
        };
        Some((
            ticks,
            immune || kind.is_some_and(BuiltinKind::fire_immune),
            kind,
        ))
    }

    pub(in crate::game) fn entity_type_category(&self, key: EntityTypeKey) -> Option<MobCategory> {
        let name = mod_api::__private::entity_type_key_id(key)?;
        Some(match &*name {
            "minecraft:ender_dragon" => MobCategory::Monster,
            name => self
                .common
                .res
                .mob_types()
                .get(name)
                .map_or(MobCategory::Misc, |kind| mob_category(&kind.category)),
        })
    }

    pub(in crate::game) fn entity_spectator(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        Some(match self.native_entity_read_target(lp, entity)? {
            Target::Player => self.own_player_is_spectator(lp),
            Target::Mob(_) => {
                let mob = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get(self.client_entity_key(entity)?)?;
                &*mob.kind.id == "minecraft:player" && mob.extra.spectator
            }
            _ => false,
        })
    }

    pub(in crate::game) fn entity_is_sitting(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        match self.native_target_body(lp, self.native_entity_read_target(lp, entity)?)? {
            Body::Mob(mob, _) => mob.sitting(),
            Body::Player(_) | Body::Other(_) => None,
        }
    }
    pub(in crate::game) fn entity_custom_name_visible(&self, entity: EntityRef) -> Option<bool> {
        self.native_client_general(entity)
            .map(|row| row.custom_name_visible)
    }

    /// `Entity.tickCount` of a client's own copy: the local player's, or that of an entity the
    /// server added to the level the client shows, whatever its kind, counted by the client's
    /// entity pass (`Entity.commonTick`) since the client added it.
    pub(in crate::game) fn client_entity_tick_count(&self, entity: EntityRef) -> Option<i32> {
        let (remote, id) = self.native_client_entity_context(entity).ok()?;
        // The local player from its admission (Login, Respawn), before the server's first
        // teleport gives it a body.
        if id == remote.entity_id {
            return remote.has_logical_player.then_some(remote.own_tick_count);
        }
        let key = self.client_entity_key(entity)?;
        self.client
            .replicas
            .live_pose(key)
            .map(|pose| pose.tick_count)
    }

    /// Tracked-only fallback for a remote player without a projected `Mob` body.
    /// Production callers (`entity_fire_immune` and `entity_is_on_fire`) resolve projected
    /// bodies first and reach this helper only when `native_entity_read_target` returns `None`.
    pub(in crate::game) fn client_tracked_player_fire_immunity(
        &self,
        entity: EntityRef,
    ) -> Option<bool> {
        let (kind, _) = self.native_client_tracked(entity)?;
        (kind == "minecraft:player").then_some(())?;
        self.client.remote.as_ref()?;
        self.client
            .tracked_fire_immunity(wire_entity_id(entity.id().get()))
    }

    pub(in crate::game) fn client_entity_is_shift_key_down(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        Some(match self.native_client_entity_target(lp, entity)? {
            Target::Player => self.held_mapping(sunrise_client::actions::Action::Sneak),
            _ => false,
        })
    }

    pub(in crate::game) fn client_entity_main_arm(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<mod_api::MainHand> {
        let target = self.native_client_entity_target(lp, entity)?;
        let left = match target {
            Target::Player => self.client.settings.main_hand_left,
            Target::Mob(_) => sunrise_sim::mobs::mob_synced_ref(
                &self.client.replica_store,
                self.client_live_key(entity)?,
            )?
            .main_arm_left(),
            Target::Stand(_) | Target::Dragon(_) => false,
            _ => return None,
        };
        Some(if left {
            mod_api::MainHand::Left
        } else {
            mod_api::MainHand::Right
        })
    }

    pub(in crate::game) fn entity_set_client_fire_immunity(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        entity: EntityRef,
        immune: bool,
    ) -> bool {
        if let Some(target) = self.native_client_entity_target(lp, entity) {
            match target {
                Target::Mob(_) => {
                    let Some(key) = self.client_live_key(entity) else {
                        return false;
                    };
                    let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) else {
                        return false;
                    };
                    mob.mod_fire_immune = immune;
                }
                Target::Stand(_) => {
                    let Some(key) = self.client_entity_key(entity) else {
                        return false;
                    };
                    let Some(stand) = lp.common.lv.bodies.armor_stands.get_mut(key) else {
                        return false;
                    };
                    stand.mod_fire_immune = immune;
                }
                Target::Player => {
                    let Some(player) = lp.common.pl.player.as_mut() else {
                        return false;
                    };
                    player.mod_fire_immune = immune;
                    if immune {
                        player.fire_ticks = player.fire_ticks.min(0);
                    }
                }
                _ => return false,
            }
            return true;
        }
        if !self
            .native_client_tracked(entity)
            .is_some_and(|(kind, _)| kind == "minecraft:player")
        {
            return false;
        }
        self.client.remote.is_some()
            && self
                .client
                .set_tracked_fire_immunity(wire_entity_id(entity.id().get()), immune)
    }

    /// The entity's pose (`Entity.getPose`) on a client: the local player's predicted pose, or
    /// the synched `DATA_POSE` the server last sent for a kept entity.
    pub(in crate::game) fn entity_pose(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<&'static str> {
        Some(
            match self.native_target_body(lp, self.native_entity_read_target(lp, entity)?)? {
                Body::Player(p) => player_pose(p.pose),
                Body::Mob(m, _) => POSES[synced_pose(m) as usize],
                Body::Other(_) => POSES[0],
            },
        )
    }

    pub(in crate::game) fn entity_is_crouching(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        if self.native_entity_read_target(lp, entity)? == Target::Player {
            return Some(lp.common.pl.player.as_ref()?.local_crouching);
        }
        Some(self.entity_pose(lp, entity)? == "crouching")
    }

    pub(in crate::game) fn entity_is_sprinting(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        Some(
            match self.native_target_body(lp, self.native_entity_read_target(lp, entity)?)? {
                Body::Player(player) => player.sprinting,
                Body::Mob(_, synced) => synced.sprinting(),
                Body::Other(_) => false,
            },
        )
    }

    pub(in crate::game) fn entity_is_in_lava(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<bool> {
        match self.native_target_body(lp, self.native_entity_read_target(lp, entity)?)? {
            Body::Player(player) => Some(player.is_in_lava()),
            Body::Mob(_, _) => Some(
                self.client
                    .replica_store
                    .base(self.client_entity_key(entity)?)?
                    .flags
                    .contains(sunrise_sim::store::base::BaseFlags::IN_LAVA),
            ),
            Body::Other(Target::General(_)) => Some(
                lp.common
                    .lv
                    .bodies
                    .general
                    .get(self.client_entity_key(entity)?)?
                    .fluids
                    .in_lava,
            ),
            Body::Other(_) => None,
        }
    }

    pub(in crate::game) fn entity_invulnerable_time(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<i32> {
        match self.native_entity_read_target(lp, entity)? {
            Target::Player => Some(lp.common.pl.player.as_ref()?.health.invulnerable_time),
            Target::Mob(_) => Some(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(self.client_entity_key(entity)?)?
                    .invulnerable_time,
            ),
            _ => None,
        }
    }

    pub(in crate::game) fn entity_damage_cooldown_time(
        &self,
        lp: &crate::game::ClientTurn,
        entity: EntityRef,
    ) -> Option<i32> {
        match self.native_entity_read_target(lp, entity)? {
            Target::Player => Some(lp.common.pl.player.as_ref()?.health.hurt.cooldown),
            Target::Mob(_) => Some(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(self.client_entity_key(entity)?)?
                    .invulnerable,
            ),
            _ => None,
        }
    }

    /// `LivingEntity.yBodyRot` on a client: the local player's presentation model yaw.
    pub(in crate::game) fn entity_body_yaw(&self, entity: EntityRef) -> Option<f32> {
        self.native_client_level()?;
        let player = self.client_local_player()?;
        if self.client_player_body(player)?.entity() == entity {
            return Some(self.client.player_model.as_ref()?.body_yaw);
        }
        None
    }
}

fn mob_category(name: &str) -> MobCategory {
    match name {
        "monster" => MobCategory::Monster,
        "creature" => MobCategory::Creature,
        "ambient" => MobCategory::Ambient,
        "axolotls" => MobCategory::Axolotls,
        "underground_water_creature" => MobCategory::UndergroundWaterCreature,
        "water_creature" => MobCategory::WaterCreature,
        "water_ambient" => MobCategory::WaterAmbient,
        _ => MobCategory::Misc,
    }
}

#[cfg(test)]
mod tests {
    use crate::game::client_side::native_client_session::tests::logged_client;
    use crate::game::native_entity_refs::tests::with_game_role_client;
    use sunrise_core::prepared_test_support::{SERVER_INPUTS, STREAMING_INPUTS};
    use sunrise_gameplay_common::game::{
        commands_common::Target, execution_role::ExecutionRole, in_own_process,
        native_entity_state_common::NativeEntityStateCommonGameExt1 as _,
    };
    use sunrise_protocol::{
        entity_data::Value,
        packets::play::{self, Clientbound as C},
    };

    #[test]
    #[ignore = "daily"]
    fn tracked_player_fire_immunity_keeps_a_high_bit_id() {
        const NAME: &str = "game::client_side::native_entity_state_client::tests::tracked_player_fire_immunity_keeps_a_high_bit_id";
        in_own_process(NAME, || {
            let root = crate::prepared_test_root::prepared_root(&[
                STREAMING_INPUTS,
                SERVER_INPUTS,
                &["entity-models.json", "gameplay-facts.json"],
            ]);
            with_game_role_client(root, ExecutionRole::Client, |game| {
                game.with_here(|game, lp| {
                    let _server = logged_client(game, lp);

                    // 1. Tracked remote players with a projected `Mob` body (both positive and
                    //    high-bit wire IDs): `entity_fire_immune`, `entity_is_on_fire`, and mob flame
                    //    draw state all read the projected `Mob` store that
                    //    `entity_set_client_fire_immunity` writes.
                    for (wire_id, handle_id) in
                        [(12_i32, 12_u32), (-2_147_483_647_i32, 0x8000_0001)]
                    {
                        game.spawn_entity(
                            lp,
                            wire_id,
                            "minecraft:player",
                            [0.0, 64.0, 0.0],
                            [0.0; 3],
                        );
                        game.handle_packet(
                            lp,
                            C::SetEntityData(play::SetEntityData {
                                id: wire_id,
                                values: vec![(0, 0, Value::Byte(1))],
                            }),
                        )
                        .unwrap();

                        let entity = game.client_entity_ref_by_wire(handle_id).unwrap();
                        assert_eq!(
                            game.native_client_entity_target(lp, entity),
                            Some(Target::Mob(handle_id))
                        );
                        assert_eq!(game.entity_fire_immune(lp, entity), Some(false));
                        assert_eq!(game.entity_is_on_fire(lp, entity), Some(true));
                        let key = game.client_entity_key(entity).unwrap();
                        let base = game.client.replica_store.base(key).unwrap();
                        assert!(
                            lp.common
                                .lv
                                .bodies
                                .mobs
                                .get(key)
                                .unwrap()
                                .is_on_fire_with_synced(
                                    base,
                                    game.tracked_entity_on_fire(handle_id)
                                )
                        );

                        for (grant, burning) in [(true, false), (false, true)] {
                            assert!(game.entity_set_client_fire_immunity(lp, entity, grant));
                            assert_eq!(game.entity_fire_immune(lp, entity), Some(grant));
                            assert_eq!(game.entity_is_on_fire(lp, entity), Some(burning));
                            let key = game.client_entity_key(entity).unwrap();
                            let base = game.client.replica_store.base(key).unwrap();
                            assert_eq!(
                                lp.common
                                    .lv
                                    .bodies
                                    .mobs
                                    .get(key)
                                    .unwrap()
                                    .is_on_fire_with_synced(
                                        base,
                                        game.tracked_entity_on_fire(handle_id),
                                    ),
                                burning
                            );
                        }
                    }

                    // 2. Tracked-only remote players with no projected `Mob` body (`player_type: None`,
                    //    both positive and high-bit wire IDs): `entity_fire_immune` and
                    //    `entity_is_on_fire` fall back to `client_tracked_player_fire_immunity` and
                    //    agree with `entity_set_client_fire_immunity` on the `Tracked` store.
                    game.client.remote.as_mut().unwrap().player_type = None;
                    for (wire_id, handle_id) in
                        [(13_i32, 13_u32), (-2_147_483_646_i32, 0x8000_0002)]
                    {
                        game.spawn_entity(
                            lp,
                            wire_id,
                            "minecraft:player",
                            [2.0, 64.0, 0.0],
                            [0.0; 3],
                        );
                        game.handle_packet(
                            lp,
                            C::SetEntityData(play::SetEntityData {
                                id: wire_id,
                                values: vec![(0, 0, Value::Byte(1))],
                            }),
                        )
                        .unwrap();

                        let tracked_only = game.client_entity_ref_by_wire(handle_id).unwrap();
                        assert_eq!(game.native_client_entity_target(lp, tracked_only), None);
                        assert_eq!(game.entity_fire_immune(lp, tracked_only), Some(false));
                        assert_eq!(game.entity_is_on_fire(lp, tracked_only), Some(true));
                        for (grant, burning) in [(true, false), (false, true)] {
                            assert!(game.entity_set_client_fire_immunity(lp, tracked_only, grant));
                            assert_eq!(game.entity_fire_immune(lp, tracked_only), Some(grant));
                            assert_eq!(game.entity_is_on_fire(lp, tracked_only), Some(burning));
                        }
                    }
                })
            });
        });
    }
}
