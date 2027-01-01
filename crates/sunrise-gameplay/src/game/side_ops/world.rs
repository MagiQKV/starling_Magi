#[allow(unused_variables)]
impl SideOps for crate::game::server_side::ServerState {
    type Game<'g> = crate::game::ServerGame<'g>;

    fn side_parked_block_ticks<'a>(game: &'a Self::Game<'_>, dimension: &str) -> Option<&'a Ticks> {
        game.server
            .levels
            .0
            .home_of(dimension)
            .map(|l| &l.common.block_ticks)
    }
    fn side_parked_border(&self, dim: Dim) -> Option<&sunrise_level::worldborder::WorldBorder> {
        self.levels.0.home(dim).map(|l| &l.common.border)
    }
    fn side_parked_lid_openers(
        &self,
        dimension: &str,
    ) -> Option<&std::collections::HashMap<(i32, i32, i32), i32>> {
        self.levels
            .0
            .home_of(dimension)
            .map(|l| &l.server.lid_openers)
    }
    fn side_level_world_result<'a>(
        lp: &'a crate::game::server_side::ServerTurn,
        game: &'a Self::Game<'_>,
        level: mod_api::LevelRef,
    ) -> std::result::Result<&'a World, mod_api::LevelReadError> {
        game.handle_parts(lp, level)
            .map(|parts| &parts.common.world)
    }
    fn side_parked_chunk_state(&self, dimension: &str) -> Option<&ChunkState> {
        self.levels
            .0
            .home_of(dimension)
            .map(|l| &l.server.streaming)
            .map(ChunkStreamer::state)
    }
    fn side_parked_block_shapes(
        &self,
        dimension: mod_api::DimensionKey,
    ) -> Option<(&World, &FxHashMap<[i32; 3], Shulker>)> {
        let (dim, parked) = self
            .levels
            .0
            .iter_home()
            .find(|(dim, _)| dim.key() == dimension)?;
        Some((
            &parked.common.world,
            &self.levels.0.home(dim).map(|l| &l.server.anims)?.shulkers,
        ))
    }
    fn side_parked_mob<'a>(
        game: &'a Self::Game<'_>,
        level: LevelInstance,
        key: EntityKey,
    ) -> Option<(Dim, &'a Mob)> {
        let (common, _) = game.server.levels.0.parked_level_by_instance(level)?;
        Some((common.dim(), common.bodies.mobs.get(key)?))
    }
    fn side_parked_collision<R>(
        game: &Self::Game<'_>,
        resident: &ServerResident,
        tags: &sunrise_items::items::EntityTypeTags,
        f: impl FnOnce(
            sunrise_world::collision_context::CollisionContext<'_>,
            Option<sunrise_level::collisions::PowderSnowSubject<'_>>,
        ) -> R,
    ) -> Option<R> {
        let ServerOccupant::Entity(key) = resident.occupant else {
            return None;
        };
        let (common, _) = game
            .server
            .levels
            .0
            .parked_level_by_instance(resident.level)?;
        let base = common.store.base(key).filter(|base| !base.is_removed())?;
        let support =
            sunrise_gameplay_common::game::native_entity_refs_common::body_support_collision(
                &common.bodies,
                base,
                key,
                resident.target,
                tags,
            );
        if let Some((context, subject)) = support {
            return Some(f(context, subject));
        }
        // An entity with no body of its own collides at its position, as it does in the installed level.
        let at = base.position();
        Some(f(
            sunrise_sim::motion::BodyMotion::entity_context(
                base.id.get(),
                sunrise_core::geometry::Vec3::new(at.x, at.y, at.z),
            ),
            None,
        ))
    }
    fn side_parked_target_visible(&self, dim: Dim, target: &Target) -> Option<bool> {
        self.levels.0.home_target_visible(dim, target)
    }
    fn side_resident_target_id(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        target: Target,
    ) -> Option<u32> {
        match target {
            Target::Player => game
                .server
                .players
                .actor_entity()
                .filter(|&id| id != 0)
                .or_else(|| {
                    game.server
                        .players
                        .identity(PlayerKey::CONSOLE)
                        .and_then(|id| u32::try_from(id.entity_id).ok())
                        .filter(|&id| id != 0)
                })
                .or_else(|| {
                    let id = game.server_own_entity_id(lp);
                    u32::try_from(id).ok().filter(|&id| id != 0)
                }),
            Target::Guest(conn) => game
                .server
                .lan
                .as_ref()
                .and_then(|host| game.server.players.locate(host, conn))
                .and_then(|key| game.server.players.identity(key))
                .and_then(|id| u32::try_from(id.entity_id).ok())
                .filter(|&id| id != 0),
            other => sunrise_gameplay_common::game::commands_common::target_id(other),
        }
    }
    fn side_server_resident_entity(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        id: u32,
    ) -> Option<ServerResident> {
        let entity_id = mod_api::EntityId::new(id)?;
        let target = crate::game::server_side::ServerAtRef { g: game, lp }.target(entity_id)?;
        match target {
            ServerTarget::Entity(entry) => {
                let (store, dim) = level_store(lp, game, entry.level)?;
                let target = match entry.occupant {
                    ServerOccupant::Entity(key) => {
                        let base = store.base(key).filter(|base| !base.is_removed())?;
                        let target = Target::from_family(store_family(base.kind)?, id);
                        if !game.resident_source_target_visible(lp, dim.key(), target)
                            || (matches!(target, Target::Mob(_))
                                && mob_body_removed(lp, game, entry.level, key))
                        {
                            return None;
                        }
                        target
                    }
                    ServerOccupant::Player(body) => player_target(lp, game, body)?,
                };
                Some(ServerResident {
                    level: entry.level,
                    dim,
                    occupant: entry.occupant,
                    target,
                })
            }
            ServerTarget::Part(alias) => {
                let (store, dim) = level_store(lp, game, alias.level)?;
                let key = alias.dragon_occupant.entity_key()?;
                let base = store.base(key).filter(|base| !base.is_removed())?;
                if !game.resident_source_target_visible(
                    lp,
                    dim.key(),
                    Target::Dragon(base.id.get()),
                ) {
                    return None;
                }
                store
                    .parts_of(key)
                    .any(|part| {
                        part.part_id == entity_id
                            && part.dragon_id == alias.dragon
                            && part.part == alias.part
                    })
                    .then_some(())?;
                Some(ServerResident {
                    level: alias.level,
                    dim,
                    occupant: alias.dragon_occupant,
                    target: Target::DragonPart(id),
                })
            }
        }
    }
    fn side_remote_sea_level(&self) -> Option<i32> {
        None
    }
    fn side_remote_environment(&self) -> Option<&Environment> {
        None
    }
    fn side_remote_dimension_context(&self) -> Option<(&str, Option<&DimensionFacts>)> {
        None
    }
    fn side_client_has_integrated(&self) -> bool {
        false
    }

    fn side_with_level_access<R>(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        placement_preview: bool,
        f: impl FnOnce(&Behaviours, &mut GameLevel<'_>, &mut Ticks) -> R,
    ) -> R {
        game.server_with_level_access(lp, placement_preview, f)
    }
    fn side_after_with_level(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        game.server_after_with_level(lp)
    }
    fn side_set_block_live(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        pos: [i32; 3],
        state: BlockStateId,
        flags: i32,
        create_entity: bool,
    ) -> bool {
        game.server_set_block_live(lp, pos, state, flags, create_entity)
    }
    fn side_update_chunk_tickets(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) {
        game.server_update_chunk_tickets(lp)
    }
    fn side_section_mesh_pending_in(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        section: (i32, i32, i32),
    ) -> bool {
        game.server_section_mesh_pending_in(section)
    }
    fn side_landing_change_cancelled(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        player: Option<u128>,
        position: BlockPos,
        from: BlockStateId,
        to: BlockStateId,
    ) -> bool {
        game.server_landing_change_cancelled(lp, player, position, from, to)
    }
    fn side_tick(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
    ) -> Result<()> {
        game.server_tick(lp)
    }
    fn side_drop_stack_from_eyes(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        stack: ItemStack,
        thrown_from_hand: bool,
    ) -> Option<u32> {
        game.server_drop_stack_from_eyes(lp, stack, thrown_from_hand)
    }
    fn side_give_experience_points(
        lp: &mut crate::game::server_side::ServerTurn,
        game: &mut Self::Game<'_>,
        points: i32,
    ) {
        game.server_give_experience_points(lp, points)
    }
    fn side_active_level_ref(
        lp: &crate::game::server_side::ServerTurn,
        game: &Self::Game<'_>,
        epoch: mod_api::WorldEpoch,
    ) -> Option<mod_api::LevelRef> {
        game.server_active_level_ref(lp, epoch)
    }
    fn side_recipes<'__side_g>(game: &'__side_g Self::Game<'_>) -> &'__side_g Recipes {
        game.server_recipes()
    }
    fn side_game_side_meta<'a>(
        common: &sunrise_gameplay_common::game::CommonTurn,
        _pl: &'a Box<crate::game::server_side::ServerPlayer>,
        game: &'a Self::Game<'_>,
    ) -> sunrise_gameplay_common::game::native_surface::SideMeta<'a> {
        game.server_game_side_meta(common)
    }
}
use sunrise_core::position::BlockPos;
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::GameGameExt3 as _;
use sunrise_gameplay_common::game::GameLevel;
use sunrise_gameplay_common::game::commands_common::Target;
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_gameplay_common::game::side_ops::world::{ServerResident, SideOps};
use sunrise_items::items::ItemStack;
use sunrise_level::chunk_streamer::ChunkState;
use sunrise_level::chunk_streamer::ChunkStreamer;
use sunrise_level::environment::Environment;
use sunrise_level::fast_hash::FxHashMap;
use sunrise_level::shulker_box::Shulker;
use sunrise_level::world::World;
use sunrise_sim::crafting::Recipes;
use sunrise_sim::lan::PlayerKey;
use sunrise_sim::lan::player_record::PlayerBody;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::entity_store::EntityStore;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::level_lifetime::LevelInstance;
use sunrise_sim::store::occupant::ServerOccupant;
use sunrise_sim::store::owner::ServerTarget;
use sunrise_world::dimension_type::DimensionFacts;
use sunrise_world::level::Behaviours;
use sunrise_world::level::Ticks;
use sunrise_world::registry::BlockStateId;

fn level_store<'a>(
    lp: &'a crate::game::server_side::ServerTurn,
    game: &'a crate::game::ServerGame<'_>,
    level: LevelInstance,
) -> Option<(&'a EntityStore<ServerOccupant>, Dim)> {
    let installed = &lp.common.lv;
    if installed.store.instance() == level {
        return Some((&installed.store, installed.dim()));
    }
    let (common, _) = game.server.levels.0.parked_level_by_instance(level)?;
    Some((&common.store, common.dim()))
}

fn mob_body_removed(
    lp: &crate::game::server_side::ServerTurn,
    game: &crate::game::ServerGame<'_>,
    level: LevelInstance,
    key: EntityKey,
) -> bool {
    let installed = &lp.common.lv;
    let base = if installed.store.instance() == level {
        installed.store.base(key)
    } else {
        game.server
            .levels
            .0
            .parked_level_by_instance(level)
            .and_then(|(common, _)| common.store.base(key))
    };
    base.is_some_and(|base| base.is_removed())
}

fn player_target(
    lp: &crate::game::server_side::ServerTurn,
    game: &crate::game::ServerGame<'_>,
    body: PlayerBody,
) -> Option<Target> {
    let players = &game.server.players;
    let acting = match players.actor() {
        Some(actor) => actor == body.key,
        None => body.key == PlayerKey::CONSOLE,
    };
    let state = if acting {
        &lp.common.pl.player
    } else {
        &players.get(body.key)?.common.player
    };
    if state.current_guard() != Some(body.guard) {
        return None;
    }
    if acting {
        return Some(Target::Player);
    }
    Some(Target::Guest(players.identity(body.key)?.conn))
}
