//! Object-owned passenger memory and typed entity loading.
use super::*;
use crate::game::server_side::{entity_io, natural_spawning::NewMob};
use mod_api::{__private::entity_types as vt, EntityId, EntityTypeKey};
use sunrise_core::{
    geometry::Aabb,
    random::{EntityRandom, LegacyRandom},
};
use sunrise_gameplay_common::game::resident_state::LevelBodies;
use sunrise_sim::mobs::{MobSyncedWork, mob_synced_ref};
use sunrise_sim::store::{
    base::EntityBase,
    codec::{BaseCodec as _, EntityBaseCodec, FamilyCodec as _},
    cold::ColdBase,
    entity_store::FamilyBody,
    key::EntityKey,
};

fn kind_key(kind: &str) -> Option<EntityTypeKey> {
    mod_api::__private::resolved_entity_type_key(kind)
}

fn box_at(position: Vec3, width: f64, height: f64) -> Aabb {
    let half = width / 2.0;
    Aabb::new(
        Vec3::new(position.x - half, position.y, position.z - half),
        Vec3::new(position.x + half, position.y + height, position.z + half),
    )
}

pub(super) fn key_of_id(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(EntityId::new(id)?)
        .and_then(|occupant| occupant.entity_key())
}

fn id_of_key(lp: &crate::game::server_side::ServerTurn, key: EntityKey) -> u32 {
    lp.common
        .lv
        .store
        .base(key)
        .map(|base| base.id.get())
        .expect("entity object slot")
}

impl crate::game::ServerGame<'_> {
    pub(super) fn mob_at<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> &'a Mob {
        lp.common.lv.bodies.mobs.get(key).expect("mob object slot")
    }

    pub(super) fn mob_at_mut<'a>(
        &mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> &'a mut Mob {
        lp.common
            .lv
            .bodies
            .mobs
            .get_mut(key)
            .expect("mob object slot")
    }

    /// Mutate an extant mob object.
    pub fn mob_object_mut<'a>(
        &mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<&'a mut Mob> {
        let key = key_of_id(lp, id)?;
        lp.common.lv.bodies.mobs.get_mut(key)
    }

    /// A boat object by entity id.
    pub fn boat_object<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<&'a sunrise_gameplay_common::game::boats_common::Boat> {
        lp.common.lv.bodies.boats.get(key_of_id(lp, id)?)
    }

    /// A minecart object by entity id.
    pub fn cart_object<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<&'a sunrise_gameplay_common::game::minecarts::Minecart> {
        lp.common.lv.bodies.carts.get(key_of_id(lp, id)?)
    }

    /// Internal topology only: every resident mob body.
    pub fn mob_objects<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
    ) -> impl Iterator<Item = &'a Mob> {
        lp.common.lv.bodies.mobs.iter().map(|(_, mob)| mob)
    }

    /// The base and cold state a loaded record decodes to, with `uuid` as the entity's own.
    fn loaded_parts(
        tag: &Tag,
        id: u32,
        kind: EntityTypeKey,
        uuid: [i32; 4],
        random: Option<EntityRandom>,
        known: Option<&[&str]>,
    ) -> Option<(EntityBase, ColdBase)> {
        let Tag::Compound(compound) = tag else {
            return None;
        };
        let mut parts = (
            EntityBase::new(EntityId::new(id)?, kind, uuid, Vec3::ZERO, 300),
            random.map_or_else(ColdBase::new, ColdBase::with_random),
        );
        EntityBaseCodec.read_base(compound, &mut parts).ok()?;
        if let Some(known) = known {
            entity_io::capture_unknown_on_load(tag, known, &mut parts.1);
        }
        parts.0.uuid = uuid;
        Some(parts)
    }

    /// `loaded_parts` over the mob loader's base: the codec's generic fields, the loader's pose and writes kept.
    fn loaded_mob_parts(
        tag: &Tag,
        id: u32,
        mut base: EntityBase,
        uuid: [i32; 4],
        random: EntityRandom,
    ) -> Option<(EntityBase, ColdBase)> {
        let Tag::Compound(compound) = tag else {
            return None;
        };
        let mut posed = compound.clone();
        let (at, velocity) = (base.position(), base.velocity);
        let doubles = |v: [f64; 3]| Tag::List(v.map(|d| Tag::Double(d.to_bits())).to_vec());
        posed.insert("Pos".into(), doubles([at.x, at.y, at.z]));
        posed.insert(
            "Motion".into(),
            doubles([velocity.x, velocity.y, velocity.z]),
        );
        posed.insert(
            "Rotation".into(),
            Tag::List(vec![
                Tag::Float(base.yaw.to_bits()),
                Tag::Float(base.pitch.to_bits()),
            ]),
        );
        base.id = EntityId::new(id)?;
        let mut parts = (base, ColdBase::with_random(random));
        EntityBaseCodec.read_base(&posed, &mut parts).ok()?;
        parts.0.uuid = uuid;
        Some(parts)
    }

    /// Decodes a mob's base, cold state, and body from `tag`, keeping loader pose, Shulker snap, and baby.
    pub(super) fn decode_loaded_mob(
        &self,
        tag: &Tag,
        id: u32,
        uuid: [i32; 4],
        random: LegacyRandom,
        deferred: bool,
    ) -> Option<(EntityBase, ColdBase, Mob, MobSyncedWork)> {
        let (base, mob, synced) = if deferred {
            let kind = self
                .common
                .res
                .mob_types()
                .get(&entity_nbt::kind(tag)?)?
                .clone();
            let mut base = EntityBase::new(
                EntityId::new(id)?,
                kind.type_key,
                uuid,
                entity_nbt::position(tag).unwrap_or(Vec3::ZERO),
                DEFAULT_MAX_AIR,
            );
            let (mob, synced) = entity_nbt::mob_from_nbt_deferred(
                tag,
                kind,
                &mut base,
                self.common.pack.assets.registry,
                random,
            );
            (base, mob, synced)
        } else {
            entity_nbt::mob_from_nbt_with_random(
                tag,
                self.common.res.mob_types(),
                id,
                Some(self.common.pack.assets.registry),
                random,
            )?
        };
        let (base, cold) =
            Self::loaded_mob_parts(tag, id, base, uuid, EntityRandom::own(mob.random.clone()))?;
        Some((base, cold, mob, synced))
    }

    /// Admit a decoded body into the level's store with its synced slots published; a refused one leaves no record behind.
    fn admit_loaded_object(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        parts: (EntityBase, ColdBase),
        bounds: Aabb,
        raw: Option<Tag>,
        insert: impl FnOnce(&mut LevelBodies, EntityKey),
    ) -> Option<EntityKey> {
        let body = FamilyBody::for_entity(parts.0.kind, false, is_thrown_projectile(parts.0.kind));
        self.admit_loaded_with_body(lp, parts, body, bounds, raw, insert)
    }

    /// [`Self::admit_loaded_object`] for a family body the caller already filled (a loaded mob's installed synced slots).
    fn admit_loaded_with_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        (base, cold): (EntityBase, ColdBase),
        body: FamilyBody,
        bounds: Aabb,
        raw: Option<Tag>,
        insert: impl FnOnce(&mut LevelBodies, EntityKey),
    ) -> Option<EntityKey> {
        let id = base.id.get();
        let Some(key) = entity_io::admit_loaded_body_with_raw(
            self,
            lp,
            base,
            cold,
            bounds,
            body,
            &[],
            true,
            raw,
            insert,
        ) else {
            self.forget_entity(lp, id);
            return None;
        };
        self.sync_family_slots(lp, key);
        Some(key)
    }

    pub fn load_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
    ) {
        advance_entity_id_counter(&mut self.server.next_entity);
        let id = self.server.next_entity;
        // `ItemEntity(EntityType, Level)` first: its own random draws UUID, bobOffs and yaw.
        let mut own = random_source::fresh_entity_random();
        let fresh = sunrise_sim::save::insecure_uuid(&mut own);
        let bob = own.next_float() * std::f32::consts::PI * 2.0;
        own.next_float();
        let Some(position) = entity_nbt::position(&tag) else {
            return;
        };
        let Some(mut item) = entity_nbt::item_entity_from_nbt(&tag, position, bob) else {
            return;
        };
        let uuid = uuid.unwrap_or(fresh);
        let Some(parts) = Self::loaded_parts(&tag, id, vt::ITEM, uuid, Some(own), None) else {
            return;
        };
        let bounds = box_at(parts.0.position(), 0.25, 0.25);
        let raw = self.prepare_remembered_before_bound_install(
            lp,
            id,
            Some(uuid),
            tag,
            &mut item.attachment_lifetime,
        );
        self.admit_loaded_object(lp, parts, bounds, Some(raw), |bodies, key| {
            bodies.items.insert(key, item);
        });
    }

    pub fn load_orb(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
    ) {
        let Some(position) = entity_nbt::position(&tag) else {
            return;
        };
        let mut orb = entity_nbt::orb_from_nbt(&tag, position);
        advance_entity_id_counter(&mut self.server.next_entity);
        let id = self.server.next_entity;
        let orb_uuid = with_constructor_uuid(uuid).unwrap_or_default();
        let raw = remembered_tags_raw(&tag, entity_nbt::ExperienceOrbCodec::OWNS);
        let Some(parts) = Self::loaded_parts(
            &tag,
            id,
            vt::EXPERIENCE_ORB,
            orb_uuid,
            None,
            raw.is_none()
                .then_some(entity_nbt::ExperienceOrbCodec::OWNS),
        ) else {
            return;
        };
        let bounds = box_at(parts.0.position(), 0.5, 0.5);
        self.remember_uuid(lp, id, Some(orb_uuid), &tag);
        self.bind_saved_entity_attachments(lp, id, &mut orb.attachment_lifetime);
        // An orb that came through a portal keeps its cooldown.
        self.restore_portal_cooldown(lp, id, &tag);
        self.admit_loaded_object(lp, parts, bounds, raw, |bodies, key| {
            bodies.orbs.insert(key, orb);
        });
    }

    /// The part of `Projectile.setOwner` and spawn bookkeeping a projectile gets on admission.
    fn admit_loaded_projectile(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        tag: &Tag,
        uuid: Option<[i32; 4]>,
        mut p: sunrise_sim::projectiles::Projectile,
    ) {
        let Some(kind) = kind_key(kind) else {
            return;
        };
        self.claim_owner(lp, &mut p);
        advance_entity_id_counter(&mut self.server.next_entity);
        let id = self.server.next_entity;
        // A projectile that came through a portal keeps its cooldown.
        self.restore_portal_cooldown(lp, id, tag);
        let mut random = random_source::fresh_entity_random();
        let own_uuid = uuid.unwrap_or_else(|| sunrise_sim::save::insecure_uuid(&mut random));
        let raw = if p.arrow_type.is_some() {
            let mut kept = tag.clone();
            entity_nbt::sanitize_custom_name(&mut kept);
            Some(kept)
        } else {
            remembered_tags_raw(tag, entity_nbt::PROJECTILE_OWNS)
        };
        let Some(parts) = Self::loaded_parts(
            tag,
            id,
            kind,
            own_uuid,
            Some(random),
            raw.is_none().then_some(entity_nbt::PROJECTILE_OWNS),
        ) else {
            return;
        };
        let bounds = p.bounds_at(parts.0.position());
        self.remember_uuid(lp, id, Some(own_uuid), tag);
        self.bind_saved_entity_attachments(lp, id, &mut p.attachment_lifetime);
        // Projectile.setOwner: the owner's UUID, kept by its save once the owner is gone.
        if p.owner_ref.is_none() {
            let owner = match p.owner {
                Some(Who::Player) => Some(self.acting_player_uuid(lp)),
                Some(Who::Mob(id)) => self.entity_uuid_in_level(lp, id),
                None => None,
            };
            p.owner_ref = owner.map(|uuid| {
                sunrise_sim::store::owner::EntityOwner::new(sunrise_sim::store::base::uuid_to_u128(
                    uuid,
                ))
            });
        }
        if let Some(a) = p.arrow.as_mut()
            && !p.stuck
        {
            a.spawn_pos = Some(parts.0.position());
            a.spawn_velocity = Some(parts.0.velocity);
            a.spawn_rot = Some((p.pitch, p.yaw));
        }
        self.admit_loaded_object(lp, parts, bounds, raw, |bodies, key| {
            bodies.projectiles.insert(key, p);
        });
    }

    pub fn load_arrow(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        if let Some((mut p, in_block)) =
            entity_nbt::arrow_from_nbt(&tag, player_uuid, crate::game::dispenser::tipped_effect)
        {
            if let Some(a) = p.arrow.as_mut() {
                a.last_state = in_block.and_then(|t| self.state_from_nbt(&t));
            }
            self.admit_loaded_projectile(lp, kind, &tag, uuid, p);
        }
    }

    pub(in crate::game::server_side) fn load_spit_or_bullet(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        let target = self.bullet_target(lp, &tag);
        if let Some(p) = entity_nbt::spit_or_bullet_from_nbt(&tag, player_uuid, target) {
            self.admit_loaded_projectile(lp, kind, &tag, uuid, p);
        }
    }

    pub fn load_fireball(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        if let Some(p) = entity_nbt::fireball_from_nbt(&tag, player_uuid) {
            self.admit_loaded_projectile(lp, kind, &tag, uuid, p);
        }
    }

    pub fn load_throwable(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        kind: &str,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        if let Some(p) =
            entity_nbt::throwable_from_nbt_with_items(&tag, player_uuid, self.common.res.items())
        {
            self.admit_loaded_projectile(lp, kind, &tag, uuid, p);
        }
    }

    pub(in crate::game::server_side) fn load_falling(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut tag: Tag,
        uuid: Option<[i32; 4]>,
    ) {
        if uuid.is_some_and(|u| self.target_with_uuid(lp, u).is_some()) {
            return;
        }
        entity_nbt::sanitize_custom_name(&mut tag);
        if let Some((state, position, _, age, fall_distance)) =
            entity_nbt::falling_block_from_nbt(&tag)
            && let Some(state) =
                entity_nbt::falling_state_from_nbt(self.common.pack.assets.registry, &state)
        {
            let (no_gravity, drop_item) = entity_nbt::falling_block_flags(&tag);
            advance_entity_id_counter(&mut self.server.next_entity);
            let id = self.server.next_entity;
            let uuid = with_constructor_uuid(uuid).unwrap_or_default();
            self.remember_uuid(lp, id, Some(uuid), &tag);
            let Some(parts) = Self::loaded_parts(
                &tag,
                id,
                vt::FALLING_BLOCK,
                uuid,
                None,
                Some(entity_nbt::FallingBlockCodec::OWNS),
            ) else {
                self.forget_entity(lp, id);
                return;
            };
            let bounds = sunrise_sim::falling_block::bounds(parts.0.position());
            let body = FallingBlock {
                size_answer: None,
                attachment_lifetime: Default::default(),
                // Entity.load's rotation, which nothing turns afterwards.
                rotation: entity_nbt::loaded_rotation(&tag),
                state,
                blocks_building: false,
                // DATA_START_POS is not persisted by vanilla.
                start_pos: sunrise_core::position::BlockPos::default(),
                previous: position,
                age,
                no_gravity,
                portal: sunrise_sim::nether_portal::PortalState {
                    cooldown: sunrise_sim::save::number(tag.get("PortalCooldown")).unwrap_or(0)
                        as i32,
                    process: None,
                },
                drop_item,
                fall_distance,
                ground: sunrise_world::ground_support::GroundState::from_ground_flag(
                    entity_nbt::flag(&tag, "OnGround"),
                ),
                fire_ticks: crate::game::boats::saved_fire(&tag),
                sync_delta: sunrise_sim::store::entity_store::SyncBits::EMPTY,
                stuck: Vec3::ZERO,
                damage: sunrise_sim::falling_block::Damage::from_nbt(
                    &tag,
                    self.common.res.facts().get(state).name.ends_with("anvil"),
                ),
                saved: Some(Box::new((uuid, tag.clone()))),
            };
            self.admit_loaded_object(lp, parts, bounds, None, |bodies, key| {
                bodies.falling.insert(key, body);
            });
        }
    }

    pub fn load_trident(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
    ) {
        if let Some(n) = entity_nbt::trident_from_nbt(&tag) {
            let mut t = sunrise_sim::thrown_trident::ThrownTrident::from_nbt(
                n,
                &tag,
                self.common.pack.assets.registry,
            );
            let id = self.take_entity_id();
            let uuid = with_constructor_uuid(uuid).unwrap_or_default();
            let Some(mut parts) = Self::loaded_parts(&tag, id, vt::TRIDENT, uuid, None, None)
            else {
                return;
            };
            let bounds = box_at(parts.0.position(), 0.5, 0.5);
            if let Some(random) = parts.1.random.as_mut() {
                self.resolve_trident_loyalty(lp, &mut t, random);
            }
            let raw = sanitize_remembered_raw(tag.clone());
            if self
                .admit_loaded_object(lp, parts, bounds, Some(raw), |bodies, key| {
                    bodies.tridents.insert(key, t);
                })
                .is_some()
            {
                self.remember_sidecars(lp, id, Some(uuid), &tag);
            }
        }
    }

    pub fn load_rocket(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        if let Some(r) = entity_nbt::firework_rocket_from_nbt(&tag, player_uuid) {
            let id = self.take_entity_id();
            let rocket = sunrise_gameplay_common::game::fireworks::Rocket::from_nbt(r);
            let uuid = with_constructor_uuid(uuid).unwrap_or_default();
            let Some(parts) = Self::loaded_parts(&tag, id, vt::FIREWORK_ROCKET, uuid, None, None)
            else {
                return;
            };
            let bounds =
                sunrise_gameplay_common::game::fireworks::Rocket::bounds_at(parts.0.position());
            // One that came through a portal keeps its cooldown.
            self.restore_portal_cooldown(lp, id, &tag);
            let raw = sanitize_remembered_raw(tag.clone());
            if self
                .admit_loaded_object(lp, parts, bounds, Some(raw), |bodies, key| {
                    bodies.rockets.insert(key, rocket);
                })
                .is_some()
            {
                self.remember_sidecars(lp, id, Some(uuid), &tag);
            }
        }
    }

    pub fn load_tnt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
    ) {
        self.load_tnt_with_portal(lp, tag, uuid, false);
    }

    pub(in crate::game::server_side) fn load_tnt_with_portal(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        used_portal: bool,
    ) {
        if uuid.is_some_and(|u| self.target_with_uuid(lp, u).is_some()) {
            return;
        }
        let mut tag = tag;
        let riders = self.take_passengers(lp, &mut tag);
        if let Some(position) = entity_nbt::position(&tag) {
            let id = commit_next_entity_id(&mut self.server.next_entity);
            let uuid = with_constructor_uuid(uuid).unwrap_or_default();
            let Some(parts) = Self::loaded_parts(&tag, id, vt::TNT, uuid, None, None) else {
                return;
            };
            // getShortOr: floating values floor to int before short narrowing.
            let fuse = tnt_fuse(&tag);
            let block_state = tag
                .get("block_state")
                .and_then(|v| entity_nbt::state_from_nbt(self.common.pack.assets.registry, v));
            let body = sunrise_gameplay_common::game::tnt_common::PrimedTnt {
                size_answer: None,
                used_portal,
                attachment_lifetime: Default::default(),
                rotation: [parts.0.yaw, parts.0.pitch],
                no_gravity: entity_nbt::flag(&tag, "NoGravity"),
                previous: position,
                fuse,
                ticks: 0,
                ground: sunrise_world::ground_support::GroundState::from_ground_flag(
                    entity_nbt::flag(&tag, "OnGround"),
                ),
                fall_distance: sunrise_sim::save::float(tag.get("fall_distance")).unwrap_or(0.0),
                stuck: Vec3::ZERO,
                in_water: false,
                owner: None,
                guest: None,
                // PrimedTnt.readAdditionalSaveData: 4 by default, kept to 0..128.
                power: entity_nbt::tnt_power(&tag),
                block_state,
            };
            let bounds = body.bounds_at(parts.0.position());
            let raw = sanitize_remembered_raw(tag.clone());
            if self
                .admit_loaded_object(lp, parts, bounds, Some(raw), |bodies, key| {
                    bodies.tnts.insert(key, body);
                })
                .is_some()
            {
                // `Entity.load`: the `PortalCooldown` of one that just came through.
                self.remember_sidecars(lp, id, Some(uuid), &tag);
                self.load_passengers(lp, id, riders);
            }
        }
    }

    pub fn load_boat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        k: &str,
    ) -> Option<u32> {
        if uuid.is_some_and(|u| self.target_with_uuid(lp, u).is_some()) {
            return None;
        }
        let (position, _, yaw) = entity_nbt::boat_from_nbt(&tag)?;
        let mut tag = tag;
        let riders = self.take_passengers(lp, &mut tag);
        let id = commit_next_entity_id(&mut self.server.next_entity);
        let (wood, chest) =
            sunrise_gameplay_common::game::boats_common::any_boat_wood(k).unwrap_or(("oak", false));
        let mut b = sunrise_gameplay_common::game::boats_common::Boat::new(
            std::sync::Arc::from(wood),
            position,
            yaw,
        );
        b.no_gravity = entity_nbt::flag(&tag, "NoGravity");
        b.ground.on_ground = entity_nbt::flag(&tag, "OnGround");
        b.ticks_frozen = sunrise_gameplay_common::game::boats_common::saved_ticks_frozen(&tag);
        b.pitch = entity_nbt::rotation(&tag)[1];
        // Entity.load: OnGround and fall_distance, as saved.
        (b.ground.on_ground, b.fall_distance) = entity_nbt::ground_from_nbt(&tag);
        if chest {
            b = b.with_chest();
            b.items = sunrise_sim::save::decode_items(
                tag.get("Items"),
                sunrise_gameplay_common::game::boats_common::CHEST_SLOTS,
            );
        }
        // AbstractBoat.readAdditionalSaveData: the lead's holder.
        b.leash_pending = sunrise_sim::mobs::leash::pending_from_nbt(tag.get("leash"));
        let uuid = with_constructor_uuid(uuid).unwrap_or_default();
        let parts = Self::loaded_parts(&tag, id, kind_key(k)?, uuid, None, None)?;
        let bounds = b.bounds_at(parts.0.position());
        let raw = self.prepare_remembered_before_bound_install(
            lp,
            id,
            Some(uuid),
            tag,
            &mut b.attachment_lifetime,
        );
        self.admit_loaded_object(lp, parts, bounds, Some(raw), |bodies, key| {
            bodies.boats.insert(key, b);
        })?;
        self.load_passengers(lp, id, riders);
        Some(id)
    }

    pub fn load_cart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        k: &str,
    ) -> Option<u32> {
        if uuid.is_some_and(|u| self.target_with_uuid(lp, u).is_some()) {
            return None;
        }
        let kind = sunrise_gameplay_common::game::minecarts::CartKind::from_id(k).unwrap();
        let mut tag = tag;
        let riders = self.take_passengers(lp, &mut tag);
        let id = candidate_entity_id(self.server.next_entity);
        let (mut c, _, _) =
            sunrise_gameplay_common::game::minecarts::Minecart::from_nbt(&tag, kind)?;
        sunrise_gameplay_common::game::minecarts::forget_unreadable_display(&mut c, |t| {
            self.state_from_nbt(t).is_some()
        });
        commit_decoded_entity_id(&mut self.server.next_entity, id);
        let uuid = with_constructor_uuid(uuid).unwrap_or_default();
        let parts = Self::loaded_parts(&tag, id, kind_key(k)?, uuid, None, None)?;
        let bounds = c.bounds_at(parts.0.position());
        let raw = self.prepare_remembered_before_bound_install(
            lp,
            id,
            Some(uuid),
            tag,
            &mut c.attachment_lifetime,
        );
        self.admit_loaded_object(lp, parts, bounds, Some(raw), |bodies, key| {
            bodies.carts.insert(key, c);
        })?;
        self.load_passengers(lp, id, riders);
        Some(id)
    }

    #[cfg(not(feature = "test-support"))]
    pub(in crate::game::server_side) fn uuid_admission_refused(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: Option<[i32; 4]>,
    ) -> bool {
        self.resident_uuid_conflicts(lp, uuid)
    }

    #[cfg(feature = "test-support")]
    pub fn uuid_admission_refused(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: Option<[i32; 4]>,
    ) -> bool {
        self.resident_uuid_conflicts(lp, uuid)
    }

    /// `PersistentEntitySectionManager.addEntityUuid` refuses a UUID held by another resident object.
    fn resident_uuid_conflicts(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        uuid: Option<[i32; 4]>,
    ) -> bool {
        uuid.is_some_and(|uuid| {
            self.target_with_uuid(lp, uuid)
                .is_some_and(|target| target != crate::game::commands::Target::Player)
        })
    }

    /// A saved mob and, under `Passengers`, the mobs riding it.
    pub fn load_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut tag: Tag,
        mount: Option<u32>,
    ) -> Option<u32> {
        if !self.retain_feature_eligible_entity_tree(&mut tag) {
            return None;
        }
        self.load_mob_tree(lp, tag, mount)
    }

    pub(in crate::game::server_side) fn load_mob_tree(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: Tag,
        mount: Option<u32>,
    ) -> Option<u32> {
        let uuid = entity_nbt::uuid(&tag);
        advance_entity_id_counter(&mut self.server.next_entity);
        // Structure mobs that generation left to finish: saves from before
        // they were finalized at placement, or a placement that could not.
        let mut tag = tag;
        Self::normalize_loaded_mob_tags(&mut tag);
        let mut finalize = false;
        if let Tag::Compound(c) = &mut tag {
            finalize = c.remove(&"sunrise:finalize".into()).is_some();
        }
        let riders = self.take_passengers(lp, &mut tag);
        // The mob's own random makes its UUID, kept unless the tag has one.
        let (own, fresh) = sunrise_sim::mobs::living_random();
        let uuid = uuid.unwrap_or(fresh);
        let id = self.server.next_entity;
        let (base, cold, mob, synced) = self.decode_loaded_mob(&tag, id, uuid, own, false)?;
        let id = self.install_loaded_mob(
            lp,
            id,
            (base, cold, mob, synced, uuid),
            tag,
            mount,
            finalize,
        )?;
        self.load_passengers(lp, id, riders);
        Some(id)
    }

    pub(super) fn install_loaded_mob(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        (mut base, cold, mut m, mut synced, uuid): (
            EntityBase,
            ColdBase,
            Mob,
            MobSyncedWork,
            [i32; 4],
        ),
        tag: Tag,
        mount: Option<u32>,
        finalize: bool,
    ) -> Option<u32> {
        base.id = EntityId::new(id)?;
        self.resolve_loaded_profession(&base, &mut m);
        entity_nbt::read_mob_variants(&m, &mut synced, &tag, self.world_variants());
        if sunrise_sim::mobs::camel::is_camel(m.species()) {
            sunrise_sim::mobs::camel::finish_load(&mut m, &base, self.level_data.game_time);
        }
        // `NeutralMob.readPersistentAngerSaveData`: the anger runs until its
        // end time, and the mob is angry at the target again, through
        // `Mob.setTarget` -> `asValidTarget`: a player the golem cannot attack
        // (`IronGolem.canAttack`) comes back as no target.
        m.extra.anger = sunrise_sim::mobs::anger_left(m.extra.anger_end, self.level_data.game_time);
        let anger_uuid = match tag.get("angry_at") {
            Some(Tag::IntArray(words)) if words.len() == 4 => {
                Some([words[0], words[1], words[2], words[3]])
            }
            _ => None,
        };
        // Every `NeutralMob` (the bee keeps its own anger) runs `readPersistentAngerSaveData`'s `setTarget`.
        let neutral = sunrise_sim::mobs::persistent_anger(m.species())
            || matches!(m.species(), sunrise_sim::mobs::Species::Bee);
        // Restore on the server whether or not a mod listens. The saved UUID
        // can name an unloaded entity, an online player, or another mob;
        // substituting the local player when there is no listener both changes
        // vanilla behavior and makes loading depend on mod subscriptions.
        let restore_target = neutral
            && self.common.is_logical_server()
            && self.common.native_lifecycle.epoch().is_some();
        m.extra.passenger = mount.is_some();
        let (mut base, mut cold, mut m, synced, rides) = if finalize {
            let at = base.position();
            let difficulty = self.common.local_difficulty(&lp.common, [at.x, at.y, at.z]);
            let mut new_mob = NewMob {
                base,
                cold,
                mob: m,
                synced,
                rides: Vec::new(),
                created: Vec::new(),
            };
            self.finalize_plain(
                lp,
                &mut new_mob,
                &difficulty,
                sunrise_sim::mobs::spawn_rules::Reason::Structure,
            );
            (
                new_mob.base,
                new_mob.cold,
                new_mob.mob,
                new_mob.synced,
                new_mob.rides,
            )
        } else {
            (base, cold, m, synced, Vec::new())
        };
        sunrise_sim::mobs::armor::prepare(&m, self.common.motion.attributes());
        let bounds = m.bounds_at(base.position());
        let already_died = synced.health() <= 0.0;
        let raw = self.prepare_remembered_before_bound_install(
            lp,
            id,
            Some(uuid),
            tag,
            &mut m.attachment_lifetime,
        );
        let mut body = FamilyBody::for_entity(base.kind, true, false);
        synced.install(&m, &mut base, &mut cold, &mut body);
        let key = self.admit_loaded_with_body(
            lp,
            (base, cold),
            body,
            bounds,
            Some(raw),
            |bodies, key| {
                bodies.mobs.insert(key, m);
                if already_died {
                    // A saved dying body has already passed die; loading only resumes tickDeath.
                    bodies.ensure_living_mut(key).died = true;
                }
            },
        )?;
        self.flush_resident_mob_parts(lp, id);
        // The parts' listeners may write the mob, so its slots publish again after them.
        self.sync_and_drain_mob(lp, key);
        if let Some(vehicle) = mount.and_then(EntityId::new)
            && let Some(rider) = EntityId::new(id)
        {
            let _ = self.start_riding_actor(
                lp,
                crate::game::server_side::actors::ActorRef::Entity(rider),
                crate::game::server_side::actors::ActorRef::Entity(vehicle),
                true,
                crate::game::server_side::ride_transitions::RideCause::Load,
            );
        }
        self.seat_pending_rides(lp, &rides);
        if restore_target {
            self.native_restore_loaded_target(lp, id, anger_uuid);
        }
        Some(id)
    }

    /// The supported records under an entity's `Passengers`, taken out of it; the
    /// passengers Sunrise doesn't simulate stay. An entry no entity loads
    /// from goes (`EntityType.loadPassengersRecursive` mounts only a loaded
    /// one): not a compound, or no registered type (`EntityType.by`).
    pub(super) fn take_passengers(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        tag: &mut Tag,
    ) -> Vec<Tag> {
        // Without the registry nothing can be told apart: keep every entry.
        let registry = self.entity_types_loaded();
        let mut riders = Vec::new();
        if let Tag::Compound(c) = tag
            && let Some(Tag::List(list)) = c.remove(&"Passengers".into())
        {
            let mut unknown = Vec::new();
            for p in list {
                match entity_nbt::kind(&p) {
                    Some(kind) if self.loads_as_passenger(&kind) => riders.push(p),
                    Some(kind)
                        if self.entity_type_exists(&kind)
                            || (sunrise_gameplay_common::game::general::quarantined_kind(
                                &kind,
                            ) && entity_nbt::position(&p).is_some_and(|at| {
                                self.general_quarantine_admits(lp, &p, &kind, at)
                            })) =>
                    {
                        unknown.push(p);
                    }
                    _ if !registry => unknown.push(p),
                    _ => {}
                }
            }
            if !unknown.is_empty() {
                c.insert("Passengers".into(), Tag::List(unknown));
            }
        }
        riders
    }

    /// `Entity.shouldBeSaved`: the mobs riding entity `id` under `tag`'s
    /// `Passengers`, after the passengers it kept from loading. Discarded
    /// passengers cannot save even before their list entry is swept.
    pub(super) fn mob_passenger_objects(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Vec<EntityKey> {
        let Some(vehicle) = key_of_id(lp, id) else {
            return Vec::new();
        };
        lp.common
            .lv
            .store
            .riding()
            .passengers_of(ServerOccupant::Entity(vehicle))
            .iter()
            .filter_map(|o| o.entity_key())
            .filter(|&key| {
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(key)
                    .zip(lp.common.lv.store.base(key))
                    .is_some_and(|(_, base)| !base.is_removed())
            })
            .collect()
    }

    pub fn mob_passenger_ids(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        root: u32,
    ) -> Vec<u32> {
        self.mob_passenger_objects(lp, root)
            .into_iter()
            .map(|key| id_of_key(lp, key))
            .collect()
    }

    pub(super) fn mob_object_tree_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        object: EntityKey,
    ) -> Tag {
        let id = id_of_key(lp, object);
        let mut tag = self.mob_object_nbt(lp, object);
        self.put_passengers(lp, &mut tag, id);
        tag
    }

    pub(super) fn mob_object_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        object: EntityKey,
    ) -> Tag {
        self.mob_object_tag(lp, object, true)
    }

    pub(super) fn mob_object_tag(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        object: EntityKey,
        include_id: bool,
    ) -> Tag {
        let id = id_of_key(lp, object);
        // `NeutralMob.addPersistentAngerSaveData`: the anger ends at an
        // absolute game time, so it goes on while the chunk is unloaded, and
        // the target is the entity the mob is angry at (`settle_anger_end`).
        let anger = self.mob_at(lp, object).extra.anger;
        if sunrise_sim::mobs::persistent_anger(self.mob_at(lp, object).species()) {
            // The settle stays on the live mob so later saves keep the end absolute (#13076).
            let game_time = self.level_data.game_time;
            let lv = &mut lp.common.lv;
            let base = lv.store.base(object).expect("mob base");
            let synced = mob_synced_ref(&lv.store, object).expect("mob object synced slots");
            let mob = lv.bodies.mobs.get_mut(object).expect("mob object slot");
            sunrise_sim::mobs::settle_anger_end(mob, base, synced, game_time);
        } else {
            self.mob_at_mut(lp, object).extra.anger_end = if anger > 0 {
                self.level_data.game_time + i64::from(anger)
            } else {
                -1
            };
        }
        self.mob_at_mut(lp, object).extra.angry_at = if anger > 0 {
            // A wolf and an iron golem keep their anger's target themselves,
            // also once the target is gone (`tame::update_persistent_anger`).
            if matches!(
                self.mob_at(lp, object).species(),
                sunrise_sim::mobs::Species::Wolf | sunrise_sim::mobs::Species::IronGolem
            ) {
                self.mob_at(lp, object).extra.angry_at
            } else {
                self.mob_at(lp, object).ai.target
            }
        } else {
            None
        };
        let mut retained = lp
            .common
            .lv
            .store
            .raw(object)
            .cloned()
            .unwrap_or_else(|| Tag::Compound(Default::default()));
        self.put_last_hurt_by_mob(
            lp,
            self.mob_at(lp, object),
            lp.common.lv.store.base(object).expect("mob base"),
            &mut retained,
        );
        self.save_portal_cooldown(lp, id, &mut retained);
        self.write_leash(lp, &mut retained, id);
        // Keep the mod's AI pause after attachment projection but before the
        // final passenger list, as in the persistent mob tree.
        let paused = self.mob_at(lp, object).ai.ai_paused;
        entity_nbt::write_ai_paused(paused, &mut retained);
        self.write_entity_attachments(lp, &mut retained, id);
        entity_nbt::write_ai_paused(paused, &mut retained);
        let mut out = entity_nbt::EntityTagWriter::from_saved(retained);
        entity_nbt::write_mob(
            self.mob_at(lp, object),
            lp.common.lv.store.base(object).expect("mob base"),
            mob_synced_ref(&lp.common.lv.store, object).expect("mob object synced slots"),
            &mut out,
            Some(self.common.pack.assets.registry),
            |other| {
                sunrise_gameplay_common::game::commands_common::entity_uuid_of(
                    &lp.common.lv.store,
                    other,
                )
            },
            self.common.res.items(),
            entity_nbt::MobSave {
                include_id,
                game_time: self.level_data.game_time,
                variants: Some(self.world_variants()),
            },
        );
        out.finish()
    }
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
