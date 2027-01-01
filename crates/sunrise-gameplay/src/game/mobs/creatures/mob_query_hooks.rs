// Included in creatures/mod_server.rs (server-only MobHooks impl).
impl sunrise_sim::mobs::MobHooks for crate::game::server_side::ServerAtRef<'_, '_> {
    fn block_path_type(
        &self,
        state: sunrise_world::registry::BlockStateId,
        pos: [i32; 3],
    ) -> Option<mod_api::PathType> {
        if !sunrise_gameplay_common::game::api_values::block_state::block_listens(
            mod_api::HookId::BlockPathType,
            state,
        ) {
            return None;
        }
        let level_ref = self.g.level(self.lp, self.lp.common.lv.dim().id())?;
        let level = sunrise_gameplay_common::game::native_level_signals::ReadLevel::new(
            self.lp,
            self.g,
            level_ref,
            &self.lp.common.lv.world,
        );
        let mut answer = None;
        if let Err(error) = sunrise_level::crash::contain(|| {
            level.native_block_path_type(
                sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
                state,
                &mut answer,
            );
        }) {
            log::warn!("block_path_type callback failed: {error}");
            return None;
        }
        answer
    }
    fn adjacent_block_path_type(
        &self,
        state: sunrise_world::registry::BlockStateId,
        pos: [i32; 3],
        path_type: mod_api::PathType,
        default: Option<mod_api::PathType>,
    ) -> Option<mod_api::PathType> {
        if !sunrise_gameplay_common::game::api_values::block_state::block_listens(
            mod_api::HookId::AdjacentBlockPathType,
            state,
        ) {
            return default;
        }
        let mut answer = None;
        if let Err(error) = sunrise_level::crash::contain(|| {
            self.g.native_adjacent_block_path_type(
                &*self.lp,
                sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
                state,
                path_type,
                &mut answer,
            );
        }) {
            log::warn!("adjacent_block_path_type callback failed: {error}");
            return default;
        }
        answer
    }
    fn living_change_target(
        &self,
        mob: &mut Mob,
        base: &mut EntityBase,
        synced: sunrise_sim::mobs::MobSyncedRef<'_>,
        world: &MobWorld<'_>,
        is_brain: bool,
        target: Option<Who>,
    ) -> sunrise_sim::mobs::TargetChange {
        self.g
            .native_mob_change_target_in_tick(self.lp, mob, base, synced, world, is_brain, target)
    }

    fn enderman_anger_suppressed(&self, enderman: u32, player: &PlayerView) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::EndermanAnger) {
            return false;
        }
        let Some(epoch) = self.g.common.native_lifecycle.epoch() else {
            return false;
        };
        let uuid = sunrise_sim::lan::playerdata::ints_uuid(player.uuid);
        let Some(player) = self.g.player(self.lp, uuid) else {
            return false;
        };
        let Some(enderman) = mod_api::EntityId::new(enderman) else {
            return false;
        };
        let mut cancel = false;
        self.g.native_enderman_anger(
            self.lp,
            mod_api::EntityRef::new(epoch, enderman, mod_api::Incarnation::ENTITY),
            player,
            &mut cancel,
        );
        cancel
    }

    fn gaze_disguise(&self, observer: u32, player: &PlayerView, disguised: bool) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::GazeDisguise) {
            return disguised;
        }
        let Some(epoch) = self.g.native_lifecycle.epoch() else {
            return disguised;
        };
        let uuid = sunrise_sim::lan::playerdata::ints_uuid(player.uuid);
        let Some(player) = self.g.player(self.lp, uuid) else {
            return disguised;
        };
        let Some(observer) = mod_api::EntityId::new(observer) else {
            return disguised;
        };
        let mut disguised = disguised;
        self.g.native_gaze_disguise(
            self.lp,
            mod_api::EntityRef::new(epoch, observer, mod_api::Incarnation::ENTITY),
            player,
            &mut disguised,
        );
        disguised
    }
    fn can_grief(&self, mob: u32, rule: bool) -> bool {
        self.g.entity_grief(self.lp, mob, rule)
    }
    fn grief_hooked(&self) -> bool {
        crate::game::ServerGame::grief_hooked(self.g)
    }
    fn can_entity_destroy(&self, mob: u32, pos: [i32; 3], vanilla: bool) -> bool {
        self.g.entity_may_destroy(self.lp, mob, pos, vanilla)
    }
    fn living_visibility(&self, player: &PlayerView, looking: u32, visibility: f64) -> f64 {
        let uuid = sunrise_sim::lan::playerdata::ints_uuid(player.uuid);
        let Some(player) = self.g.player(self.lp, uuid) else {
            return visibility;
        };
        let Some(body) = self.g.player_body(self.lp, player) else {
            return visibility;
        };
        self.g
            .scaled_visibility(self.lp, |_| body.entity(), looking, visibility)
    }
    fn living_visibility_mob(&self, target: u32, looking: u32, visibility: f64) -> f64 {
        let Some(target) = mod_api::EntityId::new(target) else {
            return visibility;
        };
        self.g.scaled_visibility(
            self.lp,
            |epoch| mod_api::EntityRef::new(epoch, target, mod_api::Incarnation::ENTITY),
            looking,
            visibility,
        )
    }
}
