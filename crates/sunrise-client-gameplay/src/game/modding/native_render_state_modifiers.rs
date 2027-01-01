//! Per-frame entity render-state modifiers (NeoForge's `RegisterRenderStateModifiersEvent`):
//! registered once at client startup before the first resource load, and resolved against loaded
//! entity types on every resource load. After vanilla extraction fills an [`EntityRenderState`],
//! matching modifiers run once per entity draw in registration order with a read-only
//! `&dyn ClientHost` and an optional live `EntityRef` to attach typed data (`RenderDataKey<T>`)
//! for host-less submission (`EntityRenderer::submit` and `EntityRenderLayer::submit`).
//!
//! With no modifier registered, a frame checks one `AtomicBool` and allocates nothing. When
//! modifiers are registered for specific entity kinds, unmodified kinds stay on the cached
//! projection (`Cow::Borrowed`) without cloning or invoking any callback.
use super::entity_type_rows::EntityTypeRows;
use super::native_mob_draw::entity_render_state;
use crate::game::ClientGame;
use crate::game::client_side::replicas::OwnedPose;
use glam::DVec3;
use mod_api::{
    __private::game::{CallbackOwner, discard_registration},
    ClientHost, EntityRef, EntityRenderState, EntityRenderStateModifier, HookId, LayerTarget,
    PlayerModel, RenderStateModifiers,
};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    sync::{
        Arc, OnceLock, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};
use sunrise_level::fast_hash::FxHashMap;
use sunrise_sim::mobs::{Mob, MobSyncedRef, OldLiving};
use sunrise_sim::store::base::EntityBase;

const PLAYER: &str = "minecraft:player";

/// One registered render-state modifier and its session callback owner (if added by a mod).
/// Created once at startup so a quarantined (panicked) modifier stays disabled across reloads.
#[derive(Clone)]
pub struct RegisteredModifier {
    modifier: Arc<dyn EntityRenderStateModifier>,
    owner: Option<CallbackOwner>,
}

impl RegisteredModifier {
    fn new(mod_id: Option<&'static str>, modifier: Arc<dyn EntityRenderStateModifier>) -> Self {
        Self {
            modifier,
            owner: mod_id.map(CallbackOwner::for_mod),
        }
    }

    fn is_enabled(&self) -> bool {
        self.owner.as_ref().is_none_or(CallbackOwner::is_enabled)
    }
}

pub(in crate::game) type Modifiers = Arc<[RegisteredModifier]>;

/// Raw registrations collected once at client construction, before the first resource load.
#[derive(Default)]
pub struct ModifierRegistration {
    entity: BTreeMap<String, Vec<RegisteredModifier>>, // LOOKUP
    wide: Vec<RegisteredModifier>,
    slim: Vec<RegisteredModifier>,
}

impl ModifierRegistration {
    pub fn new() -> Self {
        Self::default()
    }

    pub(in crate::game) fn register_listener(
        &mut self,
        listen: &mut dyn FnMut(&mut dyn RenderStateModifiers) -> bool,
    ) {
        let mut pending = Self::new();
        if listen(&mut pending) {
            // ORDER-FREE: sorted keys
            for (id, modifiers) in pending.entity {
                self.entity.entry(id).or_default().extend(modifiers);
            }
            self.wide.extend(pending.wide);
            self.slim.extend(pending.slim);
        } else {
            for entry in pending
                .entity
                .into_values()
                .flatten()
                .chain(pending.wide)
                .chain(pending.slim)
            {
                let mod_id = entry.owner.as_ref().map(CallbackOwner::id);
                discard_registration(
                    (
                        HookId::RegisterRenderStateModifiers,
                        "register_render_state_modifiers",
                    ),
                    mod_id,
                    entry.modifier,
                );
            }
        }
    }
}

impl RenderStateModifiers for ModifierRegistration {
    fn register(
        &mut self,
        target: LayerTarget,
        modifier: Arc<dyn EntityRenderStateModifier>,
    ) -> Result<(), String> {
        let list = match target {
            LayerTarget::Player(PlayerModel::Wide) => &mut self.wide,
            LayerTarget::Player(PlayerModel::Slim) => &mut self.slim,
            LayerTarget::Entity(id) => {
                if id == PLAYER {
                    let why = format!(
                        "the render-state modifier for {id} is refused: a player takes modifiers through its model (wide or slim)"
                    );
                    log::warn!("Sunrise: {why}");
                    return Err(why);
                }
                self.entity.entry(id).or_default()
            }
        };
        list.push(RegisteredModifier::new(
            mod_api::content::crash::current_native_mod(),
            modifier,
        ));
        Ok(())
    }
}

/// Kept once at client startup (false if already registered).
static REGISTERED: OnceLock<ModifierRegistration> = OnceLock::new();
static NO_REGISTRATIONS: OnceLock<ModifierRegistration> = OnceLock::new();
static ANY: AtomicBool = AtomicBool::new(false);
static TABLE: RwLock<Option<ModifierTable>> = RwLock::new(None);

/// Record the mods' render-state modifiers once at client startup, before the first resource load.
pub(in crate::game) fn register(registration: ModifierRegistration) {
    let _ = REGISTERED.set(registration);
}

/// Fast-path check: true when at least one render-state modifier is resolved for any entity type.
pub(in crate::game) fn any_render_state_modifiers() -> bool {
    ANY.load(Ordering::Relaxed)
}

/// Whether any enabled render-state modifier is registered for the non-player entity type `entity_type`.
/// Checks one `AtomicBool` when no modifiers are registered.
pub(in crate::game) fn has_render_state_modifiers(entity_type: &str) -> bool {
    modifiers_for(entity_type, None).is_some()
}

/// Build a base [`EntityRenderState`] for a non-living entity without family-specific sub-states.
#[allow(clippy::too_many_arguments)]
pub(in crate::game) fn basic_entity_render_state(
    id: u32,
    partial: f32,
    age: f32,
    yaw: f32,
    pitch: f32,
    position: [f64; 3],
    size: [f32; 2],
    eye_height: f32,
    camera: DVec3,
) -> EntityRenderState {
    mod_api::__private::built::EntityRenderState {
        id,
        partial,
        age,
        yaw,
        pitch,
        position,
        size,
        eye_height,
        distance_to_camera_sq: (DVec3::from_array(position) - camera).length_squared(),
        living: None,
        tnt_fuse: None,
        orb_value: None,
        painting: None,
        item_frame: None,
        attachments: None,
        equipment: None,
    }
    .into()
}

/// Look up enabled render-state modifiers for a single entity kind (or explicit player model).
/// Returns `None` without touching `TABLE` when no modifiers are registered, and `None`
/// for unmodified kinds so they stay on the cached projection path.
pub(in crate::game) fn modifiers_for(
    entity_type: &str,
    player_model: Option<PlayerModel>,
) -> Option<Modifiers> {
    if !ANY.load(Ordering::Relaxed) {
        return None;
    }
    TABLE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|t| t.of(entity_type, player_model))
}

/// Project `cached` through `modifiers`: unmodified kinds (`None`) keep `Cow::Borrowed(cached)`
/// with zero clone; modified kinds (`Some`) clone into `Cow::Owned` and run their modifiers.
fn project_with_modifiers<'a>(
    modifiers: Option<&Modifiers>,
    host: &dyn ClientHost,
    entity: Option<EntityRef>,
    cached: &'a EntityRenderState,
) -> Cow<'a, EntityRenderState> {
    let Some(modifiers) = modifiers else {
        return Cow::Borrowed(cached);
    };
    let mut owned = cached.clone();
    run_modifiers(modifiers, host, entity, &mut owned);
    Cow::Owned(owned)
}

#[derive(Default)]
struct ModifierTable {
    entities: FxHashMap<String, Modifiers>, // LOOKUP
    wide: Option<Modifiers>,
    slim: Option<Modifiers>,
}

impl ModifierTable {
    fn resolve(registration: &ModifierRegistration, rows: &EntityTypeRows) -> (Self, Vec<String>) {
        let mut unknown = Vec::new();
        let mut entities = FxHashMap::default(); // LOOKUP
        // ORDER-FREE: sorted keys
        for (id, list) in &registration.entity {
            if !rows.contains(id) {
                unknown.push(id.clone());
                continue;
            }
            if !list.is_empty() {
                entities.insert(id.clone(), Arc::from(list.as_slice()));
            }
        }
        let wide = (!registration.wide.is_empty()).then(|| Arc::from(registration.wide.as_slice()));
        let slim = (!registration.slim.is_empty()).then(|| Arc::from(registration.slim.as_slice()));
        (
            Self {
                entities,
                wide,
                slim,
            },
            unknown,
        )
    }

    fn is_empty(&self) -> bool {
        self.entities.is_empty() && self.wide.is_none() && self.slim.is_none()
    }

    fn of(&self, entity_type: &str, player_model: Option<PlayerModel>) -> Option<Modifiers> {
        let list = if entity_type == PLAYER {
            match player_model {
                Some(PlayerModel::Wide) => self.wide.as_ref(),
                Some(PlayerModel::Slim) => self.slim.as_ref(),
                None => None,
            }
        } else {
            self.entities.get(entity_type)
        };
        list.filter(|items| items.iter().any(RegisteredModifier::is_enabled))
            .cloned()
    }
}

fn run_modifiers(
    modifiers: &Modifiers,
    host: &dyn ClientHost,
    entity: Option<EntityRef>,
    state: &mut EntityRenderState,
) {
    for entry in modifiers.iter() {
        if !entry.is_enabled() {
            continue;
        }
        if let Some(owner) = entry.owner.as_ref() {
            // Isolate each mod's edits: if the callback panics, discard its partial edits and
            // dispose the rolled-back state inside the mod's containment boundary.
            let mut candidate = state.clone();
            let outcome = owner.call(
                "render-state modifier",
                "EntityRenderStateModifier::modify",
                || entry.modifier.modify(host, entity, &mut candidate),
            );
            match outcome {
                Ok(()) => *state = candidate,
                Err(_) => owner.dispose(
                    "render-state modifier",
                    "EntityRenderStateModifier::rollback",
                    candidate,
                ),
            }
        } else {
            entry.modifier.modify(host, entity, state);
        }
    }
}

/// Whether any enabled render-state modifier is registered for `mob`'s type (or player model).
/// Checks one `AtomicBool` when no modifiers are registered.
pub(in crate::game) fn has_living_render_state_modifiers(mob: &Mob) -> bool {
    let player_model = (&*mob.kind.id == PLAYER).then_some(if mob.slim {
        PlayerModel::Slim
    } else {
        PlayerModel::Wide
    });
    modifiers_for(&mob.kind.id, player_model).is_some()
}

impl ClientGame<'_> {
    /// Resolve the startup-registered entity render-state modifiers against `rows` on resource
    /// load. Unknown entity types are logged and skipped; the previous table is dropped outside
    /// the write lock.
    pub(in crate::game::client_side) fn resolve_render_state_modifiers(
        &self,
        rows: &EntityTypeRows,
    ) {
        let registered = REGISTERED
            .get()
            .unwrap_or_else(|| NO_REGISTRATIONS.get_or_init(ModifierRegistration::new));
        let (table, unknown) = ModifierTable::resolve(registered, rows);
        for id in unknown {
            log::warn!(
                "Sunrise: a render-state modifier is registered for {id}, which is no entity type; it is left out"
            );
        }
        let any = !table.is_empty();
        let previous = {
            let mut guard = TABLE.write().unwrap_or_else(PoisonError::into_inner);
            guard.replace(table)
        };
        ANY.store(any, Ordering::Relaxed);
        // Drop outside the write lock; REGISTERED still holds the primary Arcs so mod destructors
        // do not run here, and even in isolated tests no lock is held during drop.
        drop(previous);
    }

    /// Run registered render-state modifiers right after vanilla extraction for `state`.
    /// Does nothing (one `AtomicBool` check) when no modifiers are registered.
    pub(in crate::game) fn apply_render_state_modifiers(
        &self,
        lp: &crate::game::ClientTurn,
        entity_type: &str,
        player_model: Option<PlayerModel>,
        entity_id: Option<u32>,
        state: &mut EntityRenderState,
    ) {
        let Some(modifiers) = modifiers_for(entity_type, player_model) else {
            return;
        };
        let entity = entity_id.and_then(|id| self.client_entity_ref_by_wire(id));
        run_modifiers(
            &modifiers,
            &crate::game::client_side::ClientAtRef { g: self, lp },
            entity,
            state,
        );
    }

    /// Extract a living entity's [`EntityRenderState`] once per view and run any matching
    /// render-state modifiers once, so both a replacement renderer and added entity layers read
    /// the exact same extracted record.
    pub(in crate::game) fn extract_living_render_state(
        &self,
        lp: &crate::game::ClientTurn,
        mob: &Mob,
        base: &EntityBase,
        old: OldLiving,
        synced: MobSyncedRef<'_>,
        id: u32,
        pose: &OwnedPose,
        partial: f32,
        view_camera: DVec3,
        in_world: bool,
    ) -> EntityRenderState {
        let riding = self.mob_riding(id);
        let mut state = entity_render_state(
            mob,
            base,
            old,
            synced,
            id,
            riding.vehicle,
            riding.ridden,
            pose,
            partial,
            view_camera,
        );
        let player_model = (&*mob.kind.id == PLAYER).then_some(if mob.slim {
            PlayerModel::Slim
        } else {
            PlayerModel::Wide
        });
        let entity_id = (in_world && id != 0).then_some(id);
        self.apply_render_state_modifiers(lp, &mob.kind.id, player_model, entity_id, &mut state);
        state
    }

    /// Extract a non-living entity's [`EntityRenderState`] and run any registered render-state
    /// modifiers for `entity_type` when at least one modifier is active for it. Does nothing
    /// (one `AtomicBool` check) when no modifiers are registered.
    pub(in crate::game) fn run_stock_render_state_modifiers(
        &self,
        lp: &crate::game::ClientTurn,
        entity_type: &str,
        entity_id: u32,
        build: impl FnOnce() -> EntityRenderState,
    ) {
        let Some(modifiers) = modifiers_for(entity_type, None) else {
            return;
        };
        let mut state = build();
        let entity = (entity_id != 0)
            .then(|| self.client_entity_ref_by_wire(entity_id))
            .flatten();
        run_modifiers(
            &modifiers,
            &crate::game::client_side::ClientAtRef { g: self, lp },
            entity,
            &mut state,
        );
    }

    /// Project a cached [`EntityRenderState`] for `entity_type`: unmodified kinds stay on
    /// `Cow::Borrowed(cached)` without cloning; only kinds with registered modifiers clone
    /// and run their modifiers.
    pub(in crate::game) fn project_render_state<'a>(
        &self,
        lp: &crate::game::ClientTurn,
        entity_type: &str,
        player_model: Option<PlayerModel>,
        entity_id: Option<u32>,
        cached: &'a EntityRenderState,
    ) -> Cow<'a, EntityRenderState> {
        let modifiers = modifiers_for(entity_type, player_model);
        let entity = modifiers
            .as_ref()
            .and_then(|_| entity_id.and_then(|id| self.client_entity_ref_by_wire(id)));
        project_with_modifiers(
            modifiers.as_ref(),
            &crate::game::client_side::ClientAtRef { g: self, lp },
            entity,
            cached,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_render_pair_tests::spawn_entity;
    use super::*;
    use mod_api::{EntityId, Identifier, Incarnation, RenderDataKey};
    use std::sync::atomic::AtomicU64;
    use sunrise_sim::store::key::EntityKey;

    fn key_of(game: &ClientGame<'_>, wire: u32) -> EntityKey {
        game.client
            .replicas
            .key_by_wire(EntityId::new(wire).unwrap())
            .unwrap()
    }

    fn entity_ref(epoch: mod_api::WorldEpoch, id: u32) -> EntityRef {
        EntityRef::new(
            epoch,
            EntityId::new(id).unwrap(),
            Incarnation::new(1).unwrap(),
        )
    }

    fn blank_state(id: u32) -> EntityRenderState {
        mod_api::__private::built::EntityRenderState {
            id,
            partial: 0.0,
            age: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            position: [0.0; 3],
            size: [0.6, 1.95],
            eye_height: 1.74,
            distance_to_camera_sq: 0.0,
            living: None,
            tnt_fuse: None,
            orb_value: None,
            painting: None,
            item_frame: None,
            attachments: None,
            equipment: None,
        }
        .into()
    }

    /// Proves P1's isolation contract across two entities and a following frame:
    /// data attached to entity A never leaks to entity B, and frame 1's data never
    /// persists into frame 2.
    #[test]
    fn render_state_modifiers_do_not_leak_across_entities_or_frames() {
        let key: RenderDataKey<u64> =
            RenderDataKey::new(Identifier::parse("test:anim_token").unwrap());
        let frame = Arc::new(AtomicU64::new(1));

        struct PerEntityModifier {
            key: RenderDataKey<u64>,
            frame: Arc<AtomicU64>,
        }
        impl EntityRenderStateModifier for PerEntityModifier {
            fn modify(
                &self,
                _host: &dyn ClientHost,
                entity: Option<EntityRef>,
                state: &mut EntityRenderState,
            ) {
                let f = self.frame.load(Ordering::Relaxed);
                let eid = entity.map(|e| e.id().get()).unwrap_or(state.id);
                // Frame 1 attaches to both 101 and 202; frame 2 attaches only to 101.
                if eid == 101 || (eid == 202 && f == 1) {
                    state.set_render_data(&self.key, f * 1000 + u64::from(eid));
                }
            }
        }

        let rows = EntityTypeRows::parse(br#"{"minecraft:zombie":{"attributes":{}}}"#);
        let mut reg = ModifierRegistration::new();
        assert!(
            reg.register(
                LayerTarget::Entity("minecraft:player".into()),
                Arc::new(PerEntityModifier {
                    key: key.clone(),
                    frame: Arc::clone(&frame),
                }),
            )
            .is_err(),
            "minecraft:player must use LayerTarget::Player"
        );
        reg.register(
            LayerTarget::Entity("minecraft:zombie".into()),
            Arc::new(PerEntityModifier {
                key: key.clone(),
                frame: Arc::clone(&frame),
            }),
        )
        .unwrap();

        let (table, unknown) = ModifierTable::resolve(&reg, &rows);
        assert!(unknown.is_empty());
        let modifiers = table.of("minecraft:zombie", None).unwrap();
        let host = mod_api::testing::FakeHost::new();
        let epoch = mod_api::WorldEpoch::new(1);

        // Frame 1: two distinct entities extract into fresh states.
        let mut a1 = blank_state(101);
        let mut b1 = blank_state(202);
        run_modifiers(&modifiers, &host, Some(entity_ref(epoch, 101)), &mut a1);
        run_modifiers(&modifiers, &host, Some(entity_ref(epoch, 202)), &mut b1);
        assert_eq!(a1.render_data(&key), Some(&1101));
        assert_eq!(b1.render_data(&key), Some(&1202));

        // Frame 2: fresh extraction; entity 101 updates, entity 202 has no data (no leak from frame 1).
        frame.store(2, Ordering::Relaxed);
        let mut a2 = blank_state(101);
        let mut b2 = blank_state(202);
        run_modifiers(&modifiers, &host, Some(entity_ref(epoch, 101)), &mut a2);
        run_modifiers(&modifiers, &host, Some(entity_ref(epoch, 202)), &mut b2);
        assert_eq!(a2.render_data(&key), Some(&2101));
        assert_eq!(b2.render_data(&key), None);
        assert!(!b2.has_render_data(&key));
    }

    /// Proves that registering a render-state modifier for one entity kind (`minecraft:zombie`)
    /// leaves unmodified kinds (`minecraft:cow`, `minecraft:player`) on the cached projection
    /// (`Cow::Borrowed`, pointer-identical, zero modifier calls).
    #[test]
    fn unmodified_entity_kind_keeps_cached_projection() {
        let key: RenderDataKey<u32> =
            RenderDataKey::new(Identifier::parse("test:kind_tag").unwrap());
        let calls = Arc::new(AtomicU64::new(0));

        struct CountingModifier {
            key: RenderDataKey<u32>,
            calls: Arc<AtomicU64>,
        }
        impl EntityRenderStateModifier for CountingModifier {
            fn modify(
                &self,
                _host: &dyn ClientHost,
                _entity: Option<EntityRef>,
                state: &mut EntityRenderState,
            ) {
                self.calls.fetch_add(1, Ordering::Relaxed);
                state.set_render_data(&self.key, state.id);
            }
        }

        let rows = EntityTypeRows::parse(
            br#"{"minecraft:zombie":{"attributes":{}},"minecraft:cow":{"attributes":{}}}"#,
        );
        let mut reg = ModifierRegistration::new();
        reg.register(
            LayerTarget::Entity("minecraft:zombie".into()),
            Arc::new(CountingModifier {
                key: key.clone(),
                calls: Arc::clone(&calls),
            }),
        )
        .unwrap();

        let (table, unknown) = ModifierTable::resolve(&reg, &rows);
        assert!(unknown.is_empty());
        let host = mod_api::testing::FakeHost::new();
        let epoch = mod_api::WorldEpoch::new(1);

        // Unmodified kinds stay on the cached projection without cloning or calling any modifier.
        let cached_cow = blank_state(11);
        let cow_proj = project_with_modifiers(
            table.of("minecraft:cow", None).as_ref(),
            &host,
            Some(entity_ref(epoch, 11)),
            &cached_cow,
        );
        assert!(matches!(cow_proj, Cow::Borrowed(_)));
        assert!(std::ptr::eq(cow_proj.as_ref(), &cached_cow));
        assert_eq!(cow_proj.render_data(&key), None);
        assert_eq!(calls.load(Ordering::Relaxed), 0);

        let cached_player = blank_state(12);
        let player_proj = project_with_modifiers(
            table
                .of("minecraft:player", Some(PlayerModel::Wide))
                .as_ref(),
            &host,
            Some(entity_ref(epoch, 12)),
            &cached_player,
        );
        assert!(matches!(player_proj, Cow::Borrowed(_)));
        assert!(std::ptr::eq(player_proj.as_ref(), &cached_player));
        assert_eq!(calls.load(Ordering::Relaxed), 0);

        // Player with no explicit PlayerModel never falls back to Wide.
        assert!(table.of("minecraft:player", None).is_none());

        // The modified kind leaves the cached projection and receives its typed render data.
        let cached_zombie = blank_state(13);
        let zombie_proj = project_with_modifiers(
            table.of("minecraft:zombie", None).as_ref(),
            &host,
            Some(entity_ref(epoch, 13)),
            &cached_zombie,
        );
        assert!(matches!(zombie_proj, Cow::Owned(_)));
        assert_eq!(zombie_proj.render_data(&key), Some(&13));
        assert_eq!(cached_zombie.render_data(&key), None);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    /// Proves Blocker 3 & 4: a panicking modifier has its partial edits rolled back (keeping
    /// pre-call data from earlier modifiers), its panicking Drop guard contained inside
    /// `CallbackOwner`, and its quarantine preserved across a resource reload.
    #[test]
    fn panicking_modifier_discards_edits_contains_drop_and_stays_disabled_across_reload() {
        let good_key: RenderDataKey<u32> =
            RenderDataKey::new(Identifier::parse("test:good").unwrap());
        let bad_key: RenderDataKey<PanickingDrop> =
            RenderDataKey::new(Identifier::parse("test:bad").unwrap());
        let bad_calls = Arc::new(AtomicU64::new(0));

        struct PanickingDrop;
        impl Drop for PanickingDrop {
            fn drop(&mut self) {
                panic!("drop panic inside render-state data");
            }
        }

        struct GoodMod {
            key: RenderDataKey<u32>,
        }
        impl EntityRenderStateModifier for GoodMod {
            fn modify(
                &self,
                _: &dyn ClientHost,
                _: Option<EntityRef>,
                state: &mut EntityRenderState,
            ) {
                state.set_render_data(&self.key, 77);
            }
        }

        struct BadMod {
            good_key: RenderDataKey<u32>,
            bad_key: RenderDataKey<PanickingDrop>,
            calls: Arc<AtomicU64>,
        }
        impl EntityRenderStateModifier for BadMod {
            fn modify(
                &self,
                _: &dyn ClientHost,
                _: Option<EntityRef>,
                state: &mut EntityRenderState,
            ) {
                self.calls.fetch_add(1, Ordering::Relaxed);
                // Mutate earlier data and insert a value whose Drop panics, then panic.
                state.set_render_data(&self.good_key, 999);
                state.set_render_data(&self.bad_key, PanickingDrop);
                panic!("modifier panic after partial edits");
            }
        }

        let mut reg = ModifierRegistration::new();
        reg.entity
            .entry("minecraft:zombie".into())
            .or_default()
            .push(RegisteredModifier::new(
                Some("good_mod"),
                Arc::new(GoodMod {
                    key: good_key.clone(),
                }),
            ));
        reg.entity
            .entry("minecraft:zombie".into())
            .or_default()
            .push(RegisteredModifier::new(
                Some("bad_mod"),
                Arc::new(BadMod {
                    good_key: good_key.clone(),
                    bad_key: bad_key.clone(),
                    calls: Arc::clone(&bad_calls),
                }),
            ));

        let rows = EntityTypeRows::parse(br#"{"minecraft:zombie":{"attributes":{}}}"#);
        let (table1, _) = ModifierTable::resolve(&reg, &rows);
        let mods1 = table1.of("minecraft:zombie", None).unwrap();
        let host = mod_api::testing::FakeHost::new();

        // First call: good_mod sets 77, bad_mod panics -> edits rolled back, 77 preserved, bad_key absent.
        let mut state = blank_state(1);
        run_modifiers(&mods1, &host, None, &mut state);
        assert_eq!(state.render_data(&good_key), Some(&77));
        assert!(!state.has_render_data(&bad_key));
        assert_eq!(bad_calls.load(Ordering::Relaxed), 1);

        // Simulate a resource reload resolving from the same once-per-launch `reg`:
        // bad_mod stays quarantined (never invoked again), good_mod still runs.
        let (table2, _) = ModifierTable::resolve(&reg, &rows);
        let mods2 = table2.of("minecraft:zombie", None).unwrap();
        let mut state2 = blank_state(2);
        run_modifiers(&mods2, &host, None, &mut state2);
        assert_eq!(state2.render_data(&good_key), Some(&77));
        assert_eq!(bad_calls.load(Ordering::Relaxed), 1);
    }

    /// Proves Blockers 1 & 2 on the production `living_geometry` path:
    /// - Case 1 (`shared-extraction`): a living entity with both a replacement renderer and an
    ///   entity layer runs a matching modifier once per view (not twice), both consumers read the
    ///   same typed value, two entities stay isolated, and a later frame omitting the key sees
    ///   `None`.
    /// - Case 2 (`cleared-living`): a safe modifier that sets `state.living = None` skips the
    ///   entity layer cleanly without panicking.
    #[test]
    #[ignore = "daily"]
    fn production_living_draw_runs_modifier_once_for_renderer_and_layer_and_handles_cleared_living()
    {
        if super::super::native_entity_refs::tests::run_fresh_cases(
            "game::client_side::native_render_state_modifiers::tests::production_living_draw_runs_modifier_once_for_renderer_and_layer_and_handles_cleared_living",
            "SUNRISE_RENDER_STATE_MODIFIER_CHILD",
            &[
                "shared-extraction",
                "cleared-living",
                "stock-only",
                "stock-non-living",
            ],
        ) {
            return;
        }
        let case = std::env::var("SUNRISE_RENDER_STATE_MODIFIER_CHILD")
            .unwrap_or_else(|_| "shared-extraction".to_string());

        use crate::game::client_side::mods_client::{
            register_entity_renderers, register_render_state_modifiers,
        };
        use mod_api::{
            BlockEntityDrawContext, EntityRenderLayer, EntityRenderer, FrameModel, Hooks, ModEntry,
            RegisterEntityLayersEvent, RegisterEntityRenderersEvent,
            RegisterRenderStateModifiersEvent, RegistrationContext, StockLayerDraw,
        };
        use std::sync::Mutex;
        use sunrise_gameplay_common::game::creatures::living_draw::LivingFrame;
        use sunrise_gameplay_common::game::execution_role::ExecutionRole;

        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let frame = LivingFrame {
                    camera: DVec3::new(0.0, 65.62, 0.0),
                    alpha: 0.5,
                    scale: 1.0,
                    viewer: None,
                    skinning: false,
                    listened: false,
                    now: std::time::Instant::now(),
                };

                match case.as_str() {
                    "shared-extraction" => {
                        let key: RenderDataKey<u32> =
                            RenderDataKey::new(Identifier::parse("test:shared_tag").unwrap());
                        let emit = Arc::new(AtomicBool::new(true));
                        let modifier_calls = Arc::new(AtomicU64::new(0));
                        let renderer_seen = Arc::new(Mutex::new(Vec::<(u32, Option<u32>)>::new()));
                        let layer_seen = Arc::new(Mutex::new(Vec::<(u32, Option<u32>)>::new()));

                        struct TagModifier {
                            key: RenderDataKey<u32>,
                            emit: Arc<AtomicBool>,
                            calls: Arc<AtomicU64>,
                        }
                        impl EntityRenderStateModifier for TagModifier {
                            fn modify(
                                &self,
                                _: &dyn ClientHost,
                                _: Option<EntityRef>,
                                state: &mut EntityRenderState,
                            ) {
                                self.calls.fetch_add(1, Ordering::Relaxed);
                                if self.emit.load(Ordering::Relaxed) {
                                    state.set_render_data(&self.key, state.id * 10 + 3);
                                }
                            }
                        }

                        struct RecordingRenderer {
                            key: RenderDataKey<u32>,
                            seen: Arc<Mutex<Vec<(u32, Option<u32>)>>>,
                        }
                        impl EntityRenderer for RecordingRenderer {
                            fn submit(
                                &self,
                                entity: &EntityRenderState,
                                _: &mut dyn BlockEntityDrawContext,
                            ) -> Result<(), String> {
                                self.seen
                                    .lock()
                                    .unwrap()
                                    .push((entity.id, entity.render_data(&self.key).copied()));
                                Ok(())
                            }
                        }

                        struct RecordingLayer {
                            key: RenderDataKey<u32>,
                            seen: Arc<Mutex<Vec<(u32, Option<u32>)>>>,
                        }
                        impl EntityRenderLayer for RecordingLayer {
                            fn submit(
                                &self,
                                entity: &EntityRenderState,
                                _: Option<&dyn FrameModel>,
                                _: &mut dyn BlockEntityDrawContext,
                                _: &mut dyn StockLayerDraw,
                            ) -> Result<(), String> {
                                self.seen
                                    .lock()
                                    .unwrap()
                                    .push((entity.id, entity.render_data(&self.key).copied()));
                                Ok(())
                            }
                        }

                        struct SharedMod {
                            modifier: Arc<dyn EntityRenderStateModifier>,
                            renderer: Arc<dyn EntityRenderer>,
                            layer: Arc<dyn EntityRenderLayer>,
                        }
                        #[mod_api::__subscriptions]
                        impl Hooks for SharedMod {
                            fn register_render_state_modifiers(
                                &self,
                                _: &RegistrationContext,
                                event: &mut RegisterRenderStateModifiersEvent<'_>,
                            ) {
                                event
                                    .modifiers
                                    .register(
                                        LayerTarget::Entity("minecraft:zombie".into()),
                                        Arc::clone(&self.modifier),
                                    )
                                    .unwrap();
                            }
                            fn register_entity_renderers(
                                &self,
                                _: &RegistrationContext,
                                event: &mut RegisterEntityRenderersEvent<'_>,
                            ) {
                                event.renderers.register(
                                    "minecraft:zombie".into(),
                                    Arc::clone(&self.renderer),
                                );
                            }
                            fn register_entity_layers(
                                &self,
                                _: &RegistrationContext,
                                event: &mut RegisterEntityLayersEvent<'_>,
                            ) {
                                event
                                    .layers
                                    .add(
                                        LayerTarget::Entity("minecraft:zombie".into()),
                                        Arc::clone(&self.layer),
                                    )
                                    .unwrap();
                            }
                        }

                        mod_platform::testing::with_mods(
                            vec![ModEntry::new(
                                "shared_mod",
                                Box::new(SharedMod {
                                    modifier: Arc::new(TagModifier {
                                        key: key.clone(),
                                        emit: Arc::clone(&emit),
                                        calls: Arc::clone(&modifier_calls),
                                    }),
                                    renderer: Arc::new(RecordingRenderer {
                                        key: key.clone(),
                                        seen: Arc::clone(&renderer_seen),
                                    }),
                                    layer: Arc::new(RecordingLayer {
                                        key: key.clone(),
                                        seen: Arc::clone(&layer_seen),
                                    }),
                                }),
                            )]
                            .into(),
                            || {
                                register_entity_renderers(ExecutionRole::Client);
                                register_render_state_modifiers(ExecutionRole::Client);
                                game.resolve_entity_renderers(lp);

                                spawn_entity(game, lp, "minecraft:zombie", 11, [0.0, 64.0, 4.0], 0);
                                spawn_entity(game, lp, "minecraft:zombie", 22, [0.0, 64.0, 4.0], 0);
                                let zombie_a = key_of(game, 11);
                                let zombie_b = key_of(game, 22);
                                let mut out = Vec::new();
                                game.mob_run::<false>(lp, &frame, &[zombie_a], &mut out);
                                game.mob_run::<false>(lp, &frame, &[zombie_b], &mut out);

                                assert_eq!(modifier_calls.load(Ordering::Relaxed), 2);
                                assert_eq!(
                                    *renderer_seen.lock().unwrap(),
                                    vec![(11, Some(113)), (22, Some(223))]
                                );
                                assert_eq!(
                                    *layer_seen.lock().unwrap(),
                                    vec![(11, Some(113)), (22, Some(223))]
                                );

                                // Next frame: modifier omits the key -> neither consumer sees stale data.
                                emit.store(false, Ordering::Relaxed);
                                game.mob_run::<false>(lp, &frame, &[zombie_a], &mut out);
                                assert_eq!(modifier_calls.load(Ordering::Relaxed), 3);
                                assert_eq!(renderer_seen.lock().unwrap().last(), Some(&(11, None)));
                                assert_eq!(layer_seen.lock().unwrap().last(), Some(&(11, None)));
                            },
                        );
                    }
                    "cleared-living" => {
                        let modifier_calls = Arc::new(AtomicU64::new(0));
                        let layer_calls = Arc::new(AtomicU64::new(0));

                        struct ClearLivingModifier {
                            calls: Arc<AtomicU64>,
                        }
                        impl EntityRenderStateModifier for ClearLivingModifier {
                            fn modify(
                                &self,
                                _: &dyn ClientHost,
                                _: Option<EntityRef>,
                                state: &mut EntityRenderState,
                            ) {
                                self.calls.fetch_add(1, Ordering::Relaxed);
                                state.living = None;
                            }
                        }

                        struct CountingLayer {
                            calls: Arc<AtomicU64>,
                        }
                        impl EntityRenderLayer for CountingLayer {
                            fn submit(
                                &self,
                                _: &EntityRenderState,
                                _: Option<&dyn FrameModel>,
                                _: &mut dyn BlockEntityDrawContext,
                                _: &mut dyn StockLayerDraw,
                            ) -> Result<(), String> {
                                self.calls.fetch_add(1, Ordering::Relaxed);
                                Ok(())
                            }
                        }

                        struct ClearMod {
                            modifier_calls: Arc<AtomicU64>,
                            layer: Arc<dyn EntityRenderLayer>,
                        }
                        #[mod_api::__subscriptions]
                        impl Hooks for ClearMod {
                            fn register_render_state_modifiers(
                                &self,
                                _: &RegistrationContext,
                                event: &mut RegisterRenderStateModifiersEvent<'_>,
                            ) {
                                event
                                    .modifiers
                                    .register(
                                        LayerTarget::Entity("minecraft:zombie".into()),
                                        Arc::new(ClearLivingModifier {
                                            calls: Arc::clone(&self.modifier_calls),
                                        }),
                                    )
                                    .unwrap();
                            }
                            fn register_entity_layers(
                                &self,
                                _: &RegistrationContext,
                                event: &mut RegisterEntityLayersEvent<'_>,
                            ) {
                                event
                                    .layers
                                    .add(
                                        LayerTarget::Entity("minecraft:zombie".into()),
                                        Arc::clone(&self.layer),
                                    )
                                    .unwrap();
                            }
                        }

                        mod_platform::testing::with_mods(
                            vec![ModEntry::new(
                                "clear_mod",
                                Box::new(ClearMod {
                                    modifier_calls: Arc::clone(&modifier_calls),
                                    layer: Arc::new(CountingLayer {
                                        calls: Arc::clone(&layer_calls),
                                    }),
                                }),
                            )]
                            .into(),
                            || {
                                register_entity_renderers(ExecutionRole::Client);
                                register_render_state_modifiers(ExecutionRole::Client);
                                game.resolve_entity_renderers(lp);

                                spawn_entity(game, lp, "minecraft:zombie", 33, [0.0, 64.0, 4.0], 0);
                                let zombie = key_of(game, 33);
                                let mut out = Vec::new();
                                game.mob_run::<false>(lp, &frame, &[zombie], &mut out);
                                assert_eq!(modifier_calls.load(Ordering::Relaxed), 1);
                                assert_eq!(layer_calls.load(Ordering::Relaxed), 0);
                            },
                        );
                    }
                    "stock-only" => {
                        let calls = Arc::new(AtomicU64::new(0));

                        struct CountingModifier {
                            calls: Arc<AtomicU64>,
                        }
                        impl EntityRenderStateModifier for CountingModifier {
                            fn modify(
                                &self,
                                _: &dyn ClientHost,
                                _: Option<EntityRef>,
                                _: &mut EntityRenderState,
                            ) {
                                self.calls.fetch_add(1, Ordering::Relaxed);
                            }
                        }

                        struct StockOnlyMod {
                            calls: Arc<AtomicU64>,
                        }
                        #[mod_api::__subscriptions]
                        impl Hooks for StockOnlyMod {
                            fn register_render_state_modifiers(
                                &self,
                                _: &RegistrationContext,
                                event: &mut RegisterRenderStateModifiersEvent<'_>,
                            ) {
                                event
                                    .modifiers
                                    .register(
                                        LayerTarget::Entity("minecraft:zombie".into()),
                                        Arc::new(CountingModifier {
                                            calls: Arc::clone(&self.calls),
                                        }),
                                    )
                                    .unwrap();
                            }
                        }

                        mod_platform::testing::with_mods(
                            vec![ModEntry::new(
                                "stock_only_mod",
                                Box::new(StockOnlyMod {
                                    calls: Arc::clone(&calls),
                                }),
                            )]
                            .into(),
                            || {
                                register_entity_renderers(ExecutionRole::Client);
                                register_render_state_modifiers(ExecutionRole::Client);
                                game.resolve_entity_renderers(lp);

                                // No replacement renderer and no entity layer: modifier still runs.
                                spawn_entity(game, lp, "minecraft:zombie", 44, [0.0, 64.0, 4.0], 0);
                                let zombie = key_of(game, 44);
                                let mut out = Vec::new();
                                game.mob_run::<false>(lp, &frame, &[zombie], &mut out);
                                assert_eq!(calls.load(Ordering::Relaxed), 1);
                            },
                        );
                    }
                    "stock-non-living" => {
                        let stand_seen = Arc::new(Mutex::new(Vec::<u32>::new()));
                        let frame_seen = Arc::new(Mutex::new(Vec::<(u32, bool)>::new()));

                        struct StandModifier {
                            seen: Arc<Mutex<Vec<u32>>>,
                        }
                        impl EntityRenderStateModifier for StandModifier {
                            fn modify(
                                &self,
                                _: &dyn ClientHost,
                                _: Option<EntityRef>,
                                state: &mut EntityRenderState,
                            ) {
                                self.seen.lock().unwrap().push(state.id);
                            }
                        }

                        struct FrameModifier {
                            seen: Arc<Mutex<Vec<(u32, bool)>>>,
                        }
                        impl EntityRenderStateModifier for FrameModifier {
                            fn modify(
                                &self,
                                _: &dyn ClientHost,
                                _: Option<EntityRef>,
                                state: &mut EntityRenderState,
                            ) {
                                self.seen
                                    .lock()
                                    .unwrap()
                                    .push((state.id, state.item_frame.is_some()));
                            }
                        }

                        struct NonLivingMod {
                            stand_seen: Arc<Mutex<Vec<u32>>>,
                            frame_seen: Arc<Mutex<Vec<(u32, bool)>>>,
                        }
                        #[mod_api::__subscriptions]
                        impl Hooks for NonLivingMod {
                            fn register_render_state_modifiers(
                                &self,
                                _: &RegistrationContext,
                                event: &mut RegisterRenderStateModifiersEvent<'_>,
                            ) {
                                event
                                    .modifiers
                                    .register(
                                        LayerTarget::Entity("minecraft:armor_stand".into()),
                                        Arc::new(StandModifier {
                                            seen: Arc::clone(&self.stand_seen),
                                        }),
                                    )
                                    .unwrap();
                                event
                                    .modifiers
                                    .register(
                                        LayerTarget::Entity("minecraft:item_frame".into()),
                                        Arc::new(FrameModifier {
                                            seen: Arc::clone(&self.frame_seen),
                                        }),
                                    )
                                    .unwrap();
                            }
                        }

                        mod_platform::testing::with_mods(
                            vec![ModEntry::new(
                                "non_living_mod",
                                Box::new(NonLivingMod {
                                    stand_seen: Arc::clone(&stand_seen),
                                    frame_seen: Arc::clone(&frame_seen),
                                }),
                            )]
                            .into(),
                            || {
                                register_entity_renderers(ExecutionRole::Client);
                                register_render_state_modifiers(ExecutionRole::Client);
                                game.resolve_entity_renderers(lp);

                                spawn_entity(
                                    game,
                                    lp,
                                    "minecraft:armor_stand",
                                    55,
                                    [0.0, 64.0, 4.0],
                                    0,
                                );
                                spawn_entity(
                                    game,
                                    lp,
                                    "minecraft:item_frame",
                                    66,
                                    [0.0, 64.0, 0.0],
                                    3,
                                );

                                let mut out = Vec::new();
                                game.armor_stand_geometry(
                                    lp,
                                    DVec3::new(0.0, 65.62, 0.0),
                                    0.5,
                                    &mut out,
                                    &[key_of(game, 55)],
                                );
                                game.frame_geometry(lp, DVec3::new(0.5, 64.5, 4.5), 0.5, &mut out);

                                assert_eq!(*stand_seen.lock().unwrap(), vec![55]);
                                assert_eq!(*frame_seen.lock().unwrap(), vec![(66, true)]);
                            },
                        );
                    }
                    other => panic!("unexpected case: {other}"),
                }
            })
        });
    }
}
