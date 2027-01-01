use super::view_vector;
use mod_api::{BlockEntityRef, Compound};
use std::collections::HashMap;
use std::sync::OnceLock;
use sunrise_client::actions::Action;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::creatures::world_view::MobWorldSideParams;
use sunrise_gameplay_common::game::native_block_tables::BlockTables;
use sunrise_gameplay_common::game::side_ops::{
    modapi_modding::ModapiModdingSideGameExt as _, world::WorldSideGameExt as _,
};
use sunrise_items::items::Items;
use sunrise_level::world::World;
use sunrise_sim::mobs::{MobWorld, PlayerView, Seen, Species, Vehicle};
use sunrise_sim::motion::SideLevel;
use sunrise_world::registry::BlockRegistry;

static EMPTY_LID_OPENERS: OnceLock<HashMap<(i32, i32, i32), i32>> = OnceLock::new();

impl SideLevel for crate::game::client_side::ClientAtRef<'_, '_> {
    fn is_raining_at(&self, world: &World, pos: BlockPos) -> bool {
        client_game_side!(self.lp; self.g, self.g.side_game_side_meta(&self.lp.common, &self.lp.pl))
            .is_raining_at(world, pos)
    }

    fn enabled_features(&self) -> &std::sync::Arc<[String]> {
        client_game_side!(self.lp; self.g, self.g.side_game_side_meta(&self.lp.common, &self.lp.pl))
            .features
    }

    fn tag_items(&self) -> Option<&Items> {
        client_game_side!(self.lp; self.g, self.g.side_game_side_meta(&self.lp.common, &self.lp.pl))
            .tag_items
    }

    fn player_equipment(&self) -> sunrise_sim::health::PlayerEquipment<'_> {
        sunrise_gameplay_common::acting_equipment!(self.lp.common.pl)
    }

    fn living_target_alive(&self, id: u32) -> bool {
        self.g.side_living_target_alive(self.lp, id)
    }

    fn damage_types(&self) -> &sunrise_world::damage_source::Catalog {
        &self.g.common.health_resources.damage
    }

    fn block_entity(&self, world: &World, pos: BlockPos) -> Option<BlockEntityRef> {
        client_game_side!(self.lp; self.g, self.g.side_game_side_meta(&self.lp.common, &self.lp.pl))
            .block_entity(world, pos)
    }

    fn block_entity_data(
        &self,
        world: &World,
        registry: &BlockRegistry,
        entity: BlockEntityRef,
    ) -> Option<Compound> {
        client_game_side!(self.lp; self.g, self.g.side_game_side_meta(&self.lp.common, &self.lp.pl))
            .block_entity_data(world, registry, entity)
    }

    fn world_epoch(&self) -> Option<mod_api::WorldEpoch> {
        self.g.common.native_lifecycle.epoch()
    }

    fn block_states(&self) -> Option<mod_api::BlockStates<'_>> {
        Some(mod_api::BlockStates::of(self))
    }
}

impl crate::game::ClientGame<'_> {
    pub(in crate::game) fn client_player_view(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<PlayerView> {
        let p = lp.common.pl.player.as_ref()?;
        let w = f64::from(p.dimensions.width) / 2.0;
        let bounds = Aabb::new(
            Vec3::new(p.position.x - w, p.position.y, p.position.z - w),
            Vec3::new(
                p.position.x + w,
                p.position.y + f64::from(p.dimensions.height),
                p.position.z + w,
            ),
        );
        let gold_tag = self
            .common
            .res
            .items()
            .item_tags
            .get("minecraft:piglin_safe_armor");
        let gold_armor = lp
            .common
            .pl
            .armor
            .iter()
            .rev()
            .flatten()
            .any(|s| gold_tag.is_some_and(|t| t.contains(&*s.item)));
        let vehicle = self.local_vehicle().and_then(|id| {
            let key = self.client.replicas.key_by_wire_i32(id as i32)?;
            let base = self.client.replica_store.base(key)?;
            if lp.common.lv.bodies.boats.contains(key) {
                let at = base.position();
                let w = 0.6875;
                return Some(Vehicle {
                    nautilus: false,
                    bounds: Aabb::new(
                        Vec3::new(at.x - w, at.y, at.z - w),
                        Vec3::new(at.x + w, at.y + 0.5625, at.z + w),
                    ),
                    velocity: base.velocity,
                });
            }
            let m = lp.common.lv.bodies.mobs.get(key)?;
            matches!(m.species(), Species::Nautilus | Species::ZombieNautilus).then(|| Vehicle {
                nautilus: true,
                bounds: m.bounds(base),
                velocity: base.velocity,
            })
        });
        Some(PlayerView {
            position: p.position,
            bounds,
            eye: [
                p.position.x,
                p.position.y + f64::from(p.dimensions.eye_height),
                p.position.z,
            ],
            alive: !p.health.dead_or_dying(),
            invulnerable: p.invulnerable
                || p.health.permanently_invulnerable
                || p.health.invulnerable_time > 0,
            creative: lp.common.pl.creative || self.common.spectator(&lp.common),
            sneaking: self.held_mapping(Action::Sneak),
            swimming: p.swimming,
            look: view_vector(lp.common.pl.yaw, lp.common.pl.pitch),
            main_hand: self.common.held(&lp.common).map(|s| s.item.clone()),
            off_hand: lp.common.pl.offhand.as_ref().map(|s| s.item.clone()),
            head: lp.common.pl.armor[0].as_ref().map(|s| s.item.clone()),
            chest: lp.common.pl.armor[1].as_ref().map(|s| s.item.clone()),
            legs: lp.common.pl.armor[2].as_ref().map(|s| s.item.clone()),
            feet: lp.common.pl.armor[3].as_ref().map(|s| s.item.clone()),
            armor_cover: lp.common.pl.armor.iter().filter(|a| a.is_some()).count() as f32 / 4.0,
            invisible: lp.common.pl.potion_effects.get("invisibility").is_some(),
            spectator: self.common.spectator(&lp.common),
            gold_armor,
            hurt_by: None,
            last_hurt: p.health.last_hurt_mob,
            velocity: p.velocity,
            yaw: lp.common.pl.yaw,
            sprinting: p.sprinting,
            riding: self.remote_riding(),
            hero: lp
                .common
                .pl
                .potion_effects
                .get("hero_of_the_village")
                .is_some(),
            effects: lp
                .common
                .pl
                .potion_effects
                .list
                .iter()
                .map(|e| e.id)
                .collect(),
            uuid: self.common.level.player_uuid.unwrap_or([0; 4]),
            remote: true,
            sleeping: lp.common.pl.sleeping.is_some(),
            sleep_timer: lp.common.pl.sleep_timer,
            passenger: self.remote_riding(),
            riding_vehicle: self.local_vehicle(),
            vehicle,
        })
    }

    pub(in crate::game) fn client_mob_side<'a>(
        &'a self,
        lp: &'a crate::game::ClientTurn,
    ) -> sunrise_gameplay_common::game::native_surface::GameSide<'a> {
        use sunrise_items::equipment::{BODY, SADDLE};
        let level = self.common.native_lifecycle.epoch().and_then(|epoch| {
            let key = lp.common.lv.dim().key();
            mod_api::__private::dimension_id(key)?;
            Some(mod_api::LevelRef::with_generation(epoch, key, 0))
        });
        sunrise_gameplay_common::game::native_surface::GameSide {
            dim: lp.common.lv.dim(),
            game_time: self.level_data.game_time,
            level,
            facts: self.common.res.facts(),
            tables: BlockTables::new(&self.common.res, &self.common.pack),
            biomes: match &self.common.world_biomes {
                Some(b) => b,
                None => self.common.res.biomes(),
            },
            biome_zoom: self.client.streaming.biome_zoom,
            behaviours: self.common.res.behaviours(),
            features: match &self.client.remote {
                Some(remote) => &remote.features,
                None => sunrise_gameplay_common::game::tables::default_client_features(),
            },
            items: self.common.res.items(),
            damage_types: &self.common.health_resources.damage,
            player_equipment: [
                lp.common.pl.inventory[lp.common.pl.selected].as_ref(),
                lp.common.pl.offhand.as_ref(),
                lp.common.pl.armor[3].as_ref(),
                lp.common.pl.armor[2].as_ref(),
                lp.common.pl.armor[1].as_ref(),
                lp.common.pl.armor[0].as_ref(),
                lp.common.pl.equipment.get(BODY),
                lp.common.pl.equipment.get(SADDLE),
            ],
            hit_borrows: sunrise_gameplay_common::game::native_surface::HitBorrows {
                living_types: self.common.res.living_type_keys(),
                attributes: self.common.motion.attributes(),
                player_effects: &lp.common.pl.potion_effects,
                player_uuid: None,
                player_incarnation: self.local_player_incarnation(),
                player_attachments: Some(&*lp.pl.attachments),
                entity_attachments: &self.common.entity_attachments,
            },
            tag_items: self
                .client
                .remote
                .as_ref()
                .and_then(|remote| remote.tags.as_ref()),
        }
    }

    pub(in crate::game) fn client_mob_world_base<'s>(
        &'s self,
        lp: &'s crate::game::ClientTurn,
        others: &'s [Seen],
        side: &'s dyn sunrise_sim::motion::SideLevel,
        actors: &'s dyn sunrise_sim::mobs::teams::ActorTeams,
    ) -> MobWorld<'s> {
        let at = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or([0.0; 3], |p| [p.position.x, p.position.y, p.position.z]);
        self.mob_world_base_with(
            lp,
            others,
            MobWorldSideParams {
                side,
                variant_tables: None,
                trading_players: None,
                player: self.client_player_view(lp),
                player_identity: None,
                leash_boats: &[],
                teams: self.client_mob_teams(actors),
                armor_stands: None,
                rides: self,
                lid_openers: EMPTY_LID_OPENERS.get_or_init(HashMap::new),
                mod_effects: None,
                mob_hooks: None,
                goal_host: None,
                asks_animal_tame: false,
                asks_living_destroy_block: false,
                asks_baby_spawn: false,
                who_lookup: None,
                difficulty: self.common.local_difficulty(&lp.common, at),
            },
        )
    }
}

use sunrise_gameplay_common::game::creatures::world_view::WorldViewExt as _;
