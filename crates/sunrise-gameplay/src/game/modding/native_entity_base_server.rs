//! Server access to runtime entity base state and its family-specific saved representation.
use super::commands::{body_by_id, body_by_id_mut, entity_key_of};
use super::native_mob_refs::mob_key;
use crate::game::ServerGame;
use sunrise_core::nbt::{Compound, Tag};
use sunrise_gameplay_common::game::{
    commands_common::Target,
    general::general_type_catalog,
    native_components::NativeComponentsGameExt1 as _,
    native_entity_base::{BuiltinKind, NativeEntityBase, owned},
};
use sunrise_sim::store::base::{BaseFlags, SHARED_FLAG_GLOWING, SHARED_FLAG_ON_FIRE};
use sunrise_sim::store::classes_generated::EntityC;
use sunrise_sim::store::{family::Family, key::EntityKey, occupant::ServerOccupant};

/// An entity's base state with what the host reads beside it.
#[derive(Clone, Copy, Debug)]
pub(in crate::game) struct BaseView {
    pub base: NativeEntityBase,
    /// `Entity.fireImmune`: the type's immunity, or the live grant the body carries.
    pub fire_immune: bool,
    /// The entity's [`BuiltinKind`], when it is one.
    pub kind: Option<BuiltinKind>,
    /// The [`owned`] values the family keeps as fields of its body.
    owned: u8,
}

impl ServerGame<'_> {
    /// The [`BuiltinKind`] of the entity `t` names.
    fn builtin_kind(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<BuiltinKind> {
        use sunrise_sim::projectiles::ProjectileKind;
        match t {
            Target::Tnt(_) => Some(BuiltinKind::Tnt),
            Target::Crystal(_) => Some(BuiltinKind::EndCrystal),
            Target::Dragon(_) | Target::DragonPart(_) => Some(BuiltinKind::EnderDragon),
            Target::Cloud(_) => Some(BuiltinKind::AreaEffectCloud),
            Target::Projectile(id) => {
                match body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.projectiles, id)?.kind {
                    ProjectileKind::WitherSkull { .. } => Some(BuiltinKind::WitherSkull),
                    ProjectileKind::ShulkerBullet { .. } => Some(BuiltinKind::ShulkerBullet),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The base state of the entity `t` names, or None when its body is gone.
    pub(in crate::game) fn read_entity_base(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<BaseView> {
        let mut base = NativeEntityBase::read(self.saved_entity_compound(lp, t));
        let (owned, fire_immune) = self.load_owned_base(lp, t, &mut base)?;
        let kind = self.builtin_kind(lp, t);
        Some(BaseView {
            base,
            fire_immune,
            kind,
            owned,
        })
    }

    /// Stores edited base state in its owning body or compound. Returns false for missing bodies and dragon parts.
    pub(in crate::game) fn update_entity_base(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        edit: impl FnOnce(&mut NativeEntityBase),
    ) -> bool {
        let Some(view) = self.read_entity_base(lp, t) else {
            return false;
        };
        let mut new = view.base;
        edit(&mut new);
        let changed = new.differing(&view.base);
        let saved = changed & !view.owned;
        if saved != 0 && !self.with_saved_entity_mut(lp, t, |tag| write_saved(&new, tag, saved)) {
            return false;
        }
        if !self.store_owned_base(lp, t, &view.base, &new) {
            return false;
        }
        if changed & owned::NO_GRAVITY != 0 {
            self.clear_stale_saved_no_gravity(lp, t);
        }
        let synced_mask =
            changed & (owned::FIRE | owned::NO_GRAVITY | owned::SILENT | owned::GLOWING);
        if synced_mask != 0
            && let Some(id) = synced_entity_base_id(t)
        {
            let on_fire = new.fire_ticks > 0
                && !view.fire_immune
                && !view
                    .kind
                    .is_some_and(BuiltinKind::is_on_fire_overridden_false);
            self.write_entity_synced_base(lp, id, &new, synced_mask, on_fire);
        }
        true
    }

    /// Writes the store's fire ticks of the entity `key` names through a journaled edit.
    pub(in crate::game) fn set_store_fire_ticks(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        ticks: i32,
    ) -> bool {
        let mut edit = self.edit_server(lp);
        let done = edit.set_fire_ticks(ServerOccupant::Entity(key), ticks);
        edit.commit();
        done
    }

    /// `baseTick`'s fire (see `client_ambient.rs`) for a kind whose `hurtServer` does nothing (eye, fangs, ominous spawner): it burns down and syncs `setSharedFlagOnFire`, which ORs in `hasVisualFire`.
    pub(in crate::game) fn burn_down_inert(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
            return;
        };
        let burning = base.fire_ticks > 0;
        let fire = base.fire_ticks - i32::from(burning);
        let on_fire = fire > 0 || base.flags.contains(BaseFlags::HAS_VISUAL_FIRE);
        let mut edit = self.edit_server(lp);
        if burning && let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_fire_ticks(fire);
        }
        if let Some(mut synced) = edit.synced(ServerOccupant::Entity(key))
            && let Some(mut view) = synced.view::<EntityC>()
        {
            let flag = SHARED_FLAG_ON_FIRE as i8;
            let shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
            let next = if on_fire {
                shared | flag
            } else {
                shared & !flag
            };
            if next != shared {
                let _ = view.set(EntityC::DATA_SHARED_FLAGS_ID, next);
            }
        }
        edit.commit();
    }

    /// Writes the store's fire ticks and invulnerable flag for `key` through a journaled edit.
    fn set_store_fire_and_invulnerable(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        fire_ticks: i32,
        invulnerable: bool,
    ) -> bool {
        let mut edit = self.edit_server(lp);
        let done = match edit.turn_view(key) {
            Some((mut actor, _)) => {
                actor.set_fire_ticks(fire_ticks);
                actor.flags_mut().set(BaseFlags::INVULNERABLE, invulnerable);
                true
            }
            None => false,
        };
        edit.commit();
        done
    }

    /// Writes the store's fire ticks, invulnerable and no-physics flags for `key` through a journaled edit.
    fn set_store_fire_invulnerable_and_no_physics(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        fire_ticks: i32,
        invulnerable: bool,
        no_physics: bool,
    ) -> bool {
        let mut edit = self.edit_server(lp);
        let done = match edit.turn_view(key) {
            Some((mut actor, _)) => {
                actor.set_fire_ticks(fire_ticks);
                actor.flags_mut().set(BaseFlags::INVULNERABLE, invulnerable);
                actor.flags_mut().set(BaseFlags::NO_PHYSICS, no_physics);
                true
            }
            None => false,
        };
        edit.commit();
        done
    }

    /// Clears stale `NoGravity` from an existing saved compound when `NO_GRAVITY` is body-owned.
    fn clear_stale_saved_no_gravity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
    ) {
        match t {
            Target::Item(_) | Target::Orb(_) | Target::Projectile(_) | Target::Tnt(_) => {
                let _ = self.edit_raw_compound(lp, t, |tag| {
                    if let Tag::Compound(map) = tag {
                        map.remove(&"NoGravity".into());
                    }
                });
            }
            Target::Falling(id) => {
                let lv = &mut lp.common.lv;
                if let Some(Tag::Compound(map)) =
                    body_by_id_mut(&lv.store, &mut lv.bodies.falling, id)
                        .and_then(|f| f.saved.as_deref_mut().map(|(_, tag)| tag))
                {
                    map.remove(&"NoGravity".into());
                }
            }
            _ => {}
        }
    }

    /// Writes a bolt's base state into the store: its flags, fire and synced flags.
    fn write_bolt_base(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        new: &NativeEntityBase,
    ) -> bool {
        self.ensure_host_store_scope(lp);
        let Ok(pin) = self
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
        else {
            return false;
        };
        let lv = &mut lp.common.lv;
        let visual_fire = lv
            .store
            .base(key)
            .is_some_and(|b| b.flags.contains(BaseFlags::HAS_VISUAL_FIRE));
        let mut edit = lv
            .store
            .edit_server(self.server.levels.0.directory_mut(), pin);
        let at = ServerOccupant::Entity(key);
        let done = match edit.turn_view(key) {
            Some((mut actor, _)) => {
                actor
                    .flags_mut()
                    .set(BaseFlags::INVULNERABLE, new.invulnerable);
                actor.set_fire_ticks(new.fire_ticks);
                true
            }
            None => false,
        };
        let done = done
            && match edit.synced(at) {
                Some(mut synced) => match synced.view::<EntityC>() {
                    Some(mut view) => {
                        let _ = view.set(EntityC::DATA_NO_GRAVITY, new.no_gravity);
                        let _ = view.set(EntityC::DATA_SILENT, new.silent);
                        let mut shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
                        let glow = SHARED_FLAG_GLOWING as i8;
                        shared = if new.glowing {
                            shared | glow
                        } else {
                            shared & !glow
                        };
                        let on_fire = SHARED_FLAG_ON_FIRE as i8;
                        shared = if visual_fire || new.fire_ticks > 0 {
                            shared | on_fire
                        } else {
                            shared & !on_fire
                        };
                        let _ = view.set(EntityC::DATA_SHARED_FLAGS_ID, shared);
                        true
                    }
                    None => false,
                },
                None => false,
            };
        if done {
            crate::game::server_side::creatures_server::borrowed_tick::drain_effect_latches(
                &mut edit,
                &mut lv.bodies,
                at,
            );
        }
        edit.commit();
        done
    }

    fn write_entity_synced_base(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        new: &NativeEntityBase,
        mask: u8,
        on_fire: bool,
    ) {
        let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
            return;
        };
        self.ensure_host_store_scope(lp);
        let Ok(pin) = self
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
        else {
            return;
        };
        let lv = &mut lp.common.lv;
        let visual_fire = lv
            .store
            .base(key)
            .is_some_and(|b| b.flags.contains(BaseFlags::HAS_VISUAL_FIRE));
        let mut edit = lv
            .store
            .edit_server(self.server.levels.0.directory_mut(), pin);
        let at = ServerOccupant::Entity(key);
        if let Some(mut synced) = edit.synced(at)
            && let Some(mut view) = synced.view::<EntityC>()
        {
            if mask & owned::NO_GRAVITY != 0 {
                let _ = view.set(EntityC::DATA_NO_GRAVITY, new.no_gravity);
            }
            if mask & owned::SILENT != 0 {
                let _ = view.set(EntityC::DATA_SILENT, new.silent);
            }
            if mask & (owned::GLOWING | owned::FIRE) != 0 {
                let mut shared = view.get(EntityC::DATA_SHARED_FLAGS_ID);
                if mask & owned::GLOWING != 0 {
                    let glow = SHARED_FLAG_GLOWING as i8;
                    shared = if new.glowing {
                        shared | glow
                    } else {
                        shared & !glow
                    };
                }
                if mask & owned::FIRE != 0 {
                    let fire = SHARED_FLAG_ON_FIRE as i8;
                    shared = if visual_fire || on_fire {
                        shared | fire
                    } else {
                        shared & !fire
                    };
                }
                let _ = view.set(EntityC::DATA_SHARED_FLAGS_ID, shared);
            }
        }
        crate::game::server_side::creatures_server::borrowed_tick::drain_effect_latches(
            &mut edit,
            &mut lv.bodies,
            at,
        );
        edit.commit();
    }

    /// Edits or creates the saved compound for kinds that keep one, returning false for other kinds.
    fn with_saved_entity_mut(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        edit: impl FnOnce(&mut Tag),
    ) -> bool {
        match t {
            Target::Falling(id) => {
                let uuid = self.uuid_for(lp, id);
                let lv = &mut lp.common.lv;
                let Some(f) = body_by_id_mut(&lv.store, &mut lv.bodies.falling, id) else {
                    return false;
                };
                let saved = f
                    .saved
                    .get_or_insert_with(|| Box::new((uuid, Tag::Compound(Compound::new()))));
                edit(&mut saved.1);
                true
            }
            Target::Spawner(id) => {
                let lv = &mut lp.common.lv;
                let Some(spawner) = body_by_id_mut(&lv.store, &mut lv.bodies.ominous_spawners, id)
                else {
                    return false;
                };
                let raw = spawner
                    .raw
                    .get_or_insert_with(|| Box::new(Tag::Compound(Compound::new())));
                edit(raw);
                true
            }
            Target::Hook(_) | Target::Knot(_) | Target::DragonPart(_) | Target::General(_) => false,
            t => self.edit_raw_compound(lp, t, edit),
        }
    }

    /// Overlays live fields over saved values and returns the [`owned`] mask and fire immunity.
    fn load_owned_base(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
        base: &mut NativeEntityBase,
    ) -> Option<(u8, bool)> {
        use owned::*;
        let lv = &lp.common.lv;
        let stored_fire = |id: u32| {
            lv.store
                .base(entity_key_of(&lv.store, id)?)
                .map(|b| b.fire_ticks)
        };
        let stored_invulnerable = |id: u32| {
            lv.store
                .base(entity_key_of(&lv.store, id)?)
                .map(|b| b.flags.contains(BaseFlags::INVULNERABLE))
        };
        Some(match t {
            Target::Player | Target::Guest(_) => {
                let p = self.native_player_body(lp, t)?;
                base.fire_ticks = p.fire_ticks;
                base.invulnerable = p.health.permanently_invulnerable;
                (FIRE | INVULNERABLE, p.mod_fire_immune)
            }
            Target::Mob(id) => {
                let key = entity_key_of(&lv.store, id)?;
                let r = sunrise_sim::mobs::mob_read(&lv.bodies.mobs, &lv.store, key)?;
                *base = NativeEntityBase {
                    fire_ticks: r.base.fire_ticks,
                    invulnerable: r.base.flags.contains(BaseFlags::INVULNERABLE),
                    no_gravity: r.synced.no_gravity(),
                    silent: r.synced.silent(),
                    glowing: r.mob.has_glowing_tag,
                };
                (ALL, r.mob.fire_immune())
            }
            Target::Stand(id) => {
                let s = body_by_id(&lv.store, &lv.bodies.armor_stands, id)?;
                base.fire_ticks = stored_fire(id)?;
                base.invulnerable = stored_invulnerable(id)?;
                base.no_gravity = s.no_gravity;
                (FIRE | INVULNERABLE | NO_GRAVITY, s.mod_fire_immune)
            }
            Target::Item(id) => {
                let i = body_by_id(&lv.store, &lv.bodies.items, id)?;
                base.fire_ticks = stored_fire(id)?;
                base.invulnerable = stored_invulnerable(id)?;
                base.no_gravity = i.no_gravity;
                // `ItemEntity.fireImmune`: a stack that fire cannot hurt.
                let immune =
                    self.stack_can_be_hurt_by(&i.stack, "minecraft:in_fire") == Some(false);
                (FIRE | INVULNERABLE | NO_GRAVITY, immune)
            }
            Target::Orb(id) => {
                let o = body_by_id(&lv.store, &lv.bodies.orbs, id)?;
                base.fire_ticks = stored_fire(id)?;
                base.invulnerable = stored_invulnerable(id)?;
                base.no_gravity = o.no_gravity;
                (FIRE | INVULNERABLE | NO_GRAVITY, false)
            }
            Target::Boat(id) => {
                let b = body_by_id(&lv.store, &lv.bodies.boats, id)?;
                base.fire_ticks = stored_fire(id)?;
                base.invulnerable = stored_invulnerable(id)?;
                base.no_gravity = b.no_gravity;
                (FIRE | INVULNERABLE | NO_GRAVITY, false)
            }
            Target::Cart(id) => {
                let c = body_by_id(&lv.store, &lv.bodies.carts, id)?;
                base.fire_ticks = c.fire_ticks;
                base.invulnerable = stored_invulnerable(id)?;
                base.no_gravity = c.no_gravity;
                (FIRE | INVULNERABLE | NO_GRAVITY, false)
            }
            Target::Projectile(id) => {
                let key = entity_key_of(&lv.store, id)?;
                let p = lv.bodies.projectiles.get(key)?;
                base.no_gravity = p.no_gravity;
                base.invulnerable = stored_invulnerable(id)?;
                match p.arrow.as_ref() {
                    Some(a) => {
                        base.fire_ticks = a.fire_ticks;
                        (FIRE | INVULNERABLE | NO_GRAVITY, false)
                    }
                    None => {
                        base.fire_ticks = p.fire_ticks;
                        // No projectile type is built with `.fireImmune()`.
                        (FIRE | INVULNERABLE | NO_GRAVITY, false)
                    }
                }
            }
            Target::Trident(id) => {
                let key = entity_key_of(&lv.store, id)?;
                let t = lv.bodies.tridents.get(key)?;
                base.fire_ticks = t.fire_ticks;
                base.no_gravity = t.no_gravity;
                base.invulnerable = stored_invulnerable(id)?;
                (FIRE | INVULNERABLE | NO_GRAVITY, false)
            }
            Target::Tnt(id) => {
                let t = body_by_id(&lv.store, &lv.bodies.tnts, id)?;
                base.fire_ticks = stored_fire(id)?;
                base.invulnerable = stored_invulnerable(id)?;
                base.no_gravity = t.no_gravity;
                (
                    FIRE | INVULNERABLE | NO_GRAVITY,
                    BuiltinKind::Tnt.fire_immune(),
                )
            }
            Target::Falling(id) => {
                let key = entity_key_of(&lv.store, id)?;
                let f = lv.bodies.falling.get(key)?;
                base.fire_ticks = f.fire_ticks;
                base.no_gravity = f.no_gravity;
                base.invulnerable = stored_invulnerable(id)?;
                (FIRE | INVULNERABLE | NO_GRAVITY, false)
            }
            Target::Crystal(id) => {
                let c = body_by_id(&lv.store, &lv.bodies.crystals, id)?;
                base.fire_ticks = c.fire;
                base.invulnerable = c.invulnerable;
                (FIRE | INVULNERABLE, BuiltinKind::EndCrystal.fire_immune())
            }
            Target::Bolt(id) => {
                body_by_id(&lv.store, &lv.bodies.bolts, id)?;
                let stored = lv.store.base(entity_key_of(&lv.store, id)?)?;
                *base = NativeEntityBase {
                    fire_ticks: stored.fire_ticks,
                    invulnerable: stored.flags.contains(BaseFlags::INVULNERABLE),
                    no_gravity: stored.synced().no_gravity(),
                    silent: stored.synced().silent(),
                    glowing: stored.synced().shared_flag(SHARED_FLAG_GLOWING),
                };
                (ALL, false)
            }
            Target::Rocket(id) => {
                let r = body_by_id(&lv.store, &lv.bodies.rockets, id)?;
                base.silent = r.silent;
                base.fire_ticks = stored_fire(id)?;
                base.invulnerable = stored_invulnerable(id)?;
                (FIRE | INVULNERABLE | SILENT, false)
            }
            Target::Fangs(id) => {
                body_by_id(&lv.store, &lv.bodies.fangs, id)?;
                base.fire_ticks = stored_fire(id)?;
                base.invulnerable = stored_invulnerable(id)?;
                (FIRE | INVULNERABLE, false)
            }
            Target::Eye(id) => {
                let key = entity_key_of(&lv.store, id)?;
                lv.bodies.eyes.get(key)?;
                let stored = lv.store.base(key)?;
                base.fire_ticks = stored.fire_ticks;
                base.invulnerable = stored.flags.contains(BaseFlags::INVULNERABLE);
                (FIRE | INVULNERABLE, false)
            }
            Target::Dragon(_) => (0, BuiltinKind::EnderDragon.fire_immune()),
            Target::Cloud(_) => (0, BuiltinKind::AreaEffectCloud.fire_immune()),
            Target::General(id) => {
                let row = body_by_id(&lv.store, &lv.bodies.general, id)?;
                *base = row.base;
                (ALL, general_type_catalog().fire_immune(row.type_slot))
            }
            // The dragon's parts take its type.
            Target::DragonPart(_) => (ALL, BuiltinKind::EnderDragon.fire_immune()),
            // `EntityType.FISHING_BOBBER` is not fire immune; the bobber is never saved.
            Target::Hook(id) => {
                let (_, hook, _) = self.fishing_hook_by_id(lp, id)?;
                *base = hook.base;
                (ALL, false)
            }
            Target::Knot(id) => {
                let k = body_by_id(&lv.store, &lv.bodies.knots, id)?;
                *base = NativeEntityBase {
                    fire_ticks: k.fire_ticks,
                    invulnerable: k.invulnerable,
                    no_gravity: k.no_gravity,
                    silent: k.silent,
                    glowing: k.glowing,
                };
                (ALL, false)
            }
            Target::Frame(_)
            | Target::Painting(_)
            | Target::Cushion(_)
            | Target::Other(_)
            | Target::Spawner(_) => (0, false),
        })
    }

    /// Stores fields owned by the live body. Returns false for a gone body or a dragon part.
    fn store_owned_base(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        old: &NativeEntityBase,
        new: &NativeEntityBase,
    ) -> bool {
        let changed = new.differing(old);
        let sync = changed & (owned::FIRE | owned::NO_GRAVITY | owned::GLOWING) != 0;
        match t {
            Target::Player | Target::Guest(_) => {
                let Some(p) = self.native_player_body_mut(lp, t) else {
                    return false;
                };
                p.fire_ticks = new.fire_ticks;
                p.health.permanently_invulnerable = new.invulnerable;
            }
            Target::Mob(id) => {
                let Some(key) = mob_key(lp, id) else {
                    return false;
                };
                let written = self.with_mob_turn(lp, key, |t| {
                    t.base.fire_ticks = new.fire_ticks;
                    t.base.flags.set(BaseFlags::INVULNERABLE, new.invulnerable);
                    t.synced.set_no_gravity(new.no_gravity);
                    t.synced.set_silent(new.silent);
                    t.mob.has_glowing_tag = new.glowing;
                    if sync {
                        t.request_needs_sync();
                    }
                });
                if written.is_none() {
                    return false;
                }
            }
            Target::Stand(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(s) = lp.common.lv.bodies.armor_stands.get_mut(key) else {
                    return false;
                };
                s.no_gravity = new.no_gravity;
                let no_physics = s.no_physics.unwrap_or(s.marker || s.no_gravity);
                return self.set_store_fire_invulnerable_and_no_physics(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                    no_physics,
                );
            }
            Target::Item(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(i) = lp.common.lv.bodies.items.get_mut(key) else {
                    return false;
                };
                i.no_gravity = new.no_gravity;
                if changed & owned::NO_GRAVITY != 0 {
                    i.request_sync(sunrise_sim::store::entity_store::SyncBits::NEEDS);
                    self.edit_server(lp)
                        .request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
                }
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Orb(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(o) = lp.common.lv.bodies.orbs.get_mut(key) else {
                    return false;
                };
                o.no_gravity = new.no_gravity;
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Boat(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(b) = lp.common.lv.bodies.boats.get_mut(key) else {
                    return false;
                };
                b.no_gravity = new.no_gravity;
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Cart(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(c) = lp.common.lv.bodies.carts.get_mut(key) else {
                    return false;
                };
                c.fire_ticks = new.fire_ticks;
                c.no_gravity = new.no_gravity;
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Projectile(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(p) = lp.common.lv.bodies.projectiles.get_mut(key) else {
                    return false;
                };
                p.no_gravity = new.no_gravity;
                if let Some(a) = p.arrow.as_mut() {
                    a.fire_ticks = new.fire_ticks;
                } else {
                    p.fire_ticks = new.fire_ticks;
                }
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Trident(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(t) = lp.common.lv.bodies.tridents.get_mut(key) else {
                    return false;
                };
                t.fire_ticks = new.fire_ticks;
                t.no_gravity = new.no_gravity;
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Tnt(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(t) = lp.common.lv.bodies.tnts.get_mut(key) else {
                    return false;
                };
                t.no_gravity = new.no_gravity;
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Falling(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(f) = lp.common.lv.bodies.falling.get_mut(key) else {
                    return false;
                };
                f.fire_ticks = new.fire_ticks;
                f.no_gravity = new.no_gravity;
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Crystal(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(c) = lp.common.lv.bodies.crystals.get_mut(key) else {
                    return false;
                };
                c.fire = new.fire_ticks;
                c.invulnerable = new.invulnerable;
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Bolt(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                if !lp.common.lv.bodies.bolts.contains(key) {
                    return false;
                }
                return self.write_bolt_base(lp, key, new);
            }
            Target::Rocket(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(r) = lp.common.lv.bodies.rockets.get_mut(key) else {
                    return false;
                };
                r.silent = new.silent;
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Fangs(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                if !lp.common.lv.bodies.fangs.contains(key) {
                    return false;
                }
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Eye(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                if !lp.common.lv.bodies.eyes.contains(key) {
                    return false;
                }
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::General(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(row) = lp.common.lv.bodies.general.get_mut(key) else {
                    return false;
                };
                row.base = *new;
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Hook(id) => {
                let Some((key, _, _)) = self.fishing_hook_by_id(lp, id) else {
                    return false;
                };
                let Some(hook) = lp.common.lv.bodies.hooks.get_mut(key) else {
                    return false;
                };
                hook.base = *new;
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            Target::Knot(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                let Some(k) = lp.common.lv.bodies.knots.get_mut(key) else {
                    return false;
                };
                k.fire_ticks = new.fire_ticks;
                k.invulnerable = new.invulnerable;
                k.no_gravity = new.no_gravity;
                k.silent = new.silent;
                k.glowing = new.glowing;
                return self.set_store_fire_and_invulnerable(
                    lp,
                    key,
                    new.fire_ticks,
                    new.invulnerable,
                );
            }
            // Dragon part IDs are derived from the dragon and have no base-state record.
            Target::DragonPart(_) => return false,
            // Their values live in the saved compound, which `update_entity_base` wrote.
            Target::Dragon(_)
            | Target::Cloud(_)
            | Target::Frame(_)
            | Target::Painting(_)
            | Target::Cushion(_)
            | Target::Other(_)
            | Target::Spawner(_) => {}
        }
        true
    }
}

/// Writes the `mask` values of `base` into a saved entity compound.
fn write_saved(base: &NativeEntityBase, tag: &mut Tag, mask: u8) {
    if let Tag::Compound(map) = tag {
        base.write(map, mask);
    }
}

fn synced_entity_base_id(t: Target) -> Option<u32> {
    match t.family()? {
        Family::Mob | Family::Bolt => None,
        _ => t.entity_id(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;
    use std::sync::Arc;
    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_core::position::BlockPos;
    use sunrise_gameplay_common::game::{FallingBlock, resident_state::LevelBodies};
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::projectiles::{Projectile, ProjectileKind};
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        entity_store::FamilyBody,
    };
    use sunrise_sim::thrown_trident::ThrownTrident;

    const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);

    fn with_level(
        test: impl FnOnce(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn),
    ) {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                test(game, lp)
            })
        });
    }

    fn saved_invulnerable() -> Tag {
        let mut saved = Compound::new();
        saved.insert("Invulnerable".into(), Tag::Byte(1));
        Tag::Compound(saved)
    }

    fn admit(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        kind: &str,
        bounds: Aabb,
        insert: impl FnOnce(&mut LevelBodies, EntityKey),
    ) {
        let kind = mod_api::__private::resolved_entity_type_key(kind).unwrap();
        let base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            AT,
            DEFAULT_MAX_AIR,
        );
        crate::game::server_side::entity_io::admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::new(),
            bounds,
            FamilyBody::for_kind(kind),
            &[],
            true,
            insert,
        )
        .unwrap();
    }

    /// A flag set then cleared through the base API reads back clear, whatever the saved compound still says.
    fn clearing_reads_back_false(
        game: &mut ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        target: Target,
    ) {
        assert!(game.update_entity_base(lp, target, |b| b.invulnerable = true));
        assert!(game.read_entity_base(lp, target).unwrap().base.invulnerable);
        assert!(game.update_entity_base(lp, target, |b| b.invulnerable = false));
        assert!(!game.read_entity_base(lp, target).unwrap().base.invulnerable);
    }

    #[test]
    #[ignore = "daily"]
    fn a_projectile_loaded_invulnerable_reads_clear_once_cleared() {
        with_level(|game, lp| {
            let shot = Projectile::new(ProjectileKind::Snowball, AT, None);
            let kind = shot.entity_type();
            let bounds = shot.bounds_at(AT);
            admit(game, lp, 71, kind, bounds, |bodies, key| {
                bodies.projectiles.insert(key, shot);
            });
            let key = entity_key_of(&lp.common.lv.store, 71).unwrap();
            game.edit_server(lp)
                .replace_raw(key, Some(saved_invulnerable()));
            clearing_reads_back_false(game, lp, Target::Projectile(71));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_trident_loaded_invulnerable_reads_clear_once_cleared() {
        with_level(|game, lp| {
            let trident = ThrownTrident::remote(AT, 0.0, 0.0);
            let bounds = trident.bounds_at(AT);
            admit(game, lp, 72, "minecraft:trident", bounds, |bodies, key| {
                bodies.tridents.insert(key, trident);
            });
            let key = entity_key_of(&lp.common.lv.store, 72).unwrap();
            game.edit_server(lp)
                .replace_raw(key, Some(saved_invulnerable()));
            clearing_reads_back_false(game, lp, Target::Trident(72));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_falling_block_loaded_invulnerable_reads_clear_once_cleared() {
        with_level(|game, lp| {
            let state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sand")
                .unwrap();
            let body = FallingBlock {
                size_answer: None,
                ground: Default::default(),
                fire_ticks: 0,
                sync_delta: Default::default(),
                attachment_lifetime: Default::default(),
                rotation: [0.0; 2],
                state,
                blocks_building: true,
                start_pos: BlockPos::new(0, 64, 0),
                previous: AT,
                age: 0,
                no_gravity: false,
                portal: Default::default(),
                drop_item: false,
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                damage: Default::default(),
                saved: None,
            };
            let base = EntityBase::new(
                mod_api::EntityId::new(73).unwrap(),
                mod_api::__private::entity_types::FALLING_BLOCK,
                [0, 0, 0, 73],
                AT,
                DEFAULT_MAX_AIR,
            );
            game.admit_new_falling(lp, base, ColdBase::new(), body);
            assert!(game.with_saved_entity_mut(lp, Target::Falling(73), |tag| {
                *tag = saved_invulnerable();
            }));
            clearing_reads_back_false(game, lp, Target::Falling(73));
        });
    }
}
