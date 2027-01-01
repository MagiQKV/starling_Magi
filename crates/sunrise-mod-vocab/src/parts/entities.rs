use super::*;
/// What answers an entity capability for one entity type: given the entity and the lookup's
/// context (its [`EntityCapabilityKey`]'s `C`), its handler, or none to leave it to the next
/// provider. A closure is one.
pub trait EntityCapabilityProvider<T: ?Sized, C>: Send + Sync {
    /// The handler for `entity`, asked with `context`, or none.
    fn provide(&self, host: &mut dyn ServerHost, entity: EntityRef, context: C) -> Option<Box<T>>;
}
impl<T: ?Sized, C, F> EntityCapabilityProvider<T, C> for F
where
    F: Fn(&mut dyn ServerHost, EntityRef, C) -> Option<Box<T>> + Send + Sync,
{
    fn provide(&self, host: &mut dyn ServerHost, entity: EntityRef, context: C) -> Option<Box<T>> {
        self(host, entity, context)
    }
}
// no wire: trait-object alias inherits its provider trait policy; callbacks are not serialized.
/// An entity capability provider, as the registrar keeps it.
pub type EntityProvider<T, C = ()> = dyn EntityCapabilityProvider<T, C>;

/// Entity type family selected by a reserved family id in place of one entity type id.
// hidden: the registrar's reading of a reserved id; mods name a family by its id const
// exhaustive: the closed set of families the game classifies entity types into
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityCapabilityFamily {
    /// Every living entity type (`LivingEntity`) as classified by the resolved entity-type table.
    Living,
    /// Every entity type, living or not.
    All,
}

impl EntityCapabilityFamily {
    /// Every family, in the order a lookup asks their rows.
    pub const ALL: [Self; 2] = [Self::Living, Self::All];

    /// The family `id` names, or none for an id that names one entity type.
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|family| family.id() == id)
    }

    /// The reserved id that names this family.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Living => crate::LIVING_ENTITY_FAMILY,
            Self::All => crate::ALL_ENTITY_FAMILY,
        }
    }

    /// Whether `kind` belongs to this family; `Living` is false until entity types resolve.
    pub fn contains(self, kind: &str) -> bool {
        match self {
            Self::All => true,
            Self::Living => {
                crate::content::registry_keys::resolved_entity_types()
                    .get()
                    .and_then(|types| types.is_living(kind))
                    == Some(true)
            }
        }
    }
}

impl HookParts {
    pub(crate) fn entity_key(
        &self,
        key: Option<crate::EntityTypeKey>,
    ) -> &[Attached<dyn EntityPart>] {
        key.and_then(|key| self.entity_keys.get(key.0 as usize))
            .map_or(&[], Vec::as_slice)
    }
}

/// Whether any mod registered a provider for this typed capability, for any entity type.
/// The game's own lookups skip work when no mod registered one.
pub fn has_entity_providers<T: ?Sized + 'static, C: 'static>(
    key: &EntityCapabilityKey<T, C>,
) -> bool {
    installed().is_some_and(|installed| {
        let keys = &installed.keys;
        (keys.entity_capabilities.contains_key(key.name)
            || keys.entity_living_capabilities.contains_key(key.name)
            || keys.entity_all_capabilities.contains_key(key.name))
            && keys
                .entity_capability_metadata
                .get(key.name)
                .is_some_and(|known| known.binding.0 == key.binding().0)
    })
}

/// The providers mods registered for `key` and the type of `entity`, for the game's own
/// lookups (a hopper's): none where no mod registered one, so a vanilla container entity's
/// lookup costs one table check and allocates nothing, and the game needn't work out its own
/// answer. [`EntityProviders::ask`] then asks them, as the game's lookups for block entities do.
pub fn entity_providers<T: ?Sized + 'static, C: Copy + 'static>(
    key: &EntityCapabilityKey<T, C>,
    host: &dyn Host,
    entity: EntityRef,
    context: C,
) -> Option<EntityProviders<T, C>> {
    let keys = &installed()?.keys;
    let by_kind = keys.entity_capabilities.get(key.name);
    let living = keys.entity_living_capabilities.get(key.name);
    let all = keys.entity_all_capabilities.get(key.name);
    if by_kind.is_none() && living.is_none() && all.is_none() {
        return None;
    }
    let kind = entity
        .kind(host)
        .and_then(crate::content::registry_keys::entity_type_name)?;
    let parts = by_kind
        .and_then(|rows| rows.get(kind))
        .map_or(&[][..], Vec::as_slice);
    // Family rows live in disjoint storage and apply only when the type belongs to the family.
    let families = EntityCapabilityFamily::ALL.map(|family| {
        let row = match family {
            EntityCapabilityFamily::Living => living,
            EntityCapabilityFamily::All => all,
        };
        match row {
            Some(row) if family.contains(kind) => row.as_slice(),
            _ => &[],
        }
    });
    if parts.is_empty() && families.iter().all(|row| row.is_empty()) {
        return None;
    }
    Some(EntityProviders {
        parts,
        families,
        entity,
        context,
        handler: PhantomData,
    })
}

// no wire: provider lookup borrows static capability dispatch tables and process-local type identity.
/// An entity's providers of one capability ([`entity_providers`]).
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct EntityProviders<T: ?Sized + 'static, C: 'static> {
    pub(crate) parts: &'static [CapabilityPart<NativeCapabilityProvider>],
    /// The rows of the families the entity's type is in, beside its own type's row.
    pub(crate) families:
        [&'static [CapabilityPart<NativeCapabilityProvider>]; EntityCapabilityFamily::ALL.len()],
    pub(crate) entity: EntityRef,
    pub(crate) context: C,
    pub(crate) handler: PhantomData<fn() -> Box<T>>,
}

impl<T: ?Sized + 'static, C: Copy + 'static> EntityProviders<T, C> {
    pub(crate) fn answer<'host>(
        self,
        host: &mut (dyn ServerHost + 'host),
        game: impl FnOnce(&mut (dyn ServerHost + 'host)) -> bool,
    ) -> Answer<Box<T>> {
        let (entity, context) = (self.entity, self.context);
        // Destructure the closed family set so adding a variant fails to compile here.
        let [living, all] = self.families;
        let split = |row: &'static [CapabilityPart<NativeCapabilityProvider>]| {
            row.split_at(row.partition_point(|part| part.before_game))
        };
        let (exact_before, exact_after) = split(self.parts);
        let (living_before, living_after) = split(living);
        let (all_before, all_after) = split(all);
        // Within each phase (before_game, then ordinary), run exact -> living -> all.
        let providers = [
            exact_before,
            living_before,
            all_before,
            exact_after,
            living_after,
            all_after,
        ]
        .into_iter()
        .flatten();
        ask_providers(
            host,
            providers,
            ("capability provider", "capability_provider"),
            |provider, host| {
                provider
                    .get::<Arc<EntityProvider<T, C>>>()?
                    .provide(host, entity, context)
            },
            game,
        )
    }

    /// Runs `before_game`, game default, then ordinary providers (exact -> living -> all per tier).
    pub fn ask(self, host: &mut dyn ServerHost, game: bool) -> Option<Capability<T>> {
        answered(self.answer(host, |_| game), None)
    }
}

impl dyn Registrar + '_ {
    /// Attach `part` to the entity type `entity` (`minecraft:zombie`): its
    /// [`EntityPart::register_goals`] runs at every `Mob` construction of that
    /// type, spawning or loading, and its goals join the mob's selectors
    /// beside vanilla's. Its `general_entity_tick` runs for one general row
    /// of the type (#792).
    pub fn entity_part<P: EntityPart>(&mut self, entity: &str, part: P) {
        self.attach_entity_part(entity, type_name::<P>(), Arc::new(part));
    }
    /// [`Self::entity_part`] for a Part with typed state (`EntityPartState`): each entity
    /// of type `entity` keeps one `P::Data`, under `part.state_key()`. Refused, and reported
    /// as the mod's registration refusal, when the key syncs, copies on death, or was not
    /// issued in this registration pass. The entity type is checked once every type is known,
    /// when the game loads: only mob types (vanilla and mod) and mod general entity types keep
    /// Part state, and `minecraft:player`, any other vanilla family and an unknown id refuse
    /// the load, naming the type. `entity_part` itself checks no type.
    pub fn entity_part_with_state<P: crate::EntityPartState>(
        &mut self,
        entity: &str,
        part: P,
    ) -> Result<(), crate::EntityPartStateError> {
        self.declare_entity_part_state(
            entity,
            type_name::<P>(),
            crate::PartStateDeclaration::of(part.state_key()),
        )?;
        self.entity_part(entity, part);
        Ok(())
    }
    /// Answer entity capability `key` for concrete `kind` or reserved family id ([`LIVING_ENTITY_FAMILY`](crate::LIVING_ENTITY_FAMILY), [`ALL_ENTITY_FAMILY`](crate::ALL_ENTITY_FAMILY)), running exact -> living -> all per phase.
    pub fn entity_capability<T: ?Sized + 'static, C: 'static>(
        &mut self,
        key: &EntityCapabilityKey<T, C>,
        kind: &str,
        provider: impl Fn(&mut dyn ServerHost, EntityRef, C) -> Option<Box<T>> + Send + Sync + 'static,
    ) {
        let provider: Arc<EntityProvider<T, C>> = Arc::new(provider);
        self.provide_entity_capability(
            key.name,
            kind,
            false,
            NativeCapabilityProvider::of::<T, _>(provider),
        );
    }
    /// Registers an ordinary entity capability provider for every entity type (`ALL_ENTITY_FAMILY`).
    pub fn entity_capability_all<T: ?Sized + 'static, C: 'static>(
        &mut self,
        key: &EntityCapabilityKey<T, C>,
        provider: impl Fn(&mut dyn ServerHost, EntityRef, C) -> Option<Box<T>> + Send + Sync + 'static,
    ) {
        let provider: Arc<EntityProvider<T, C>> = Arc::new(provider);
        self.provide_entity_capability(
            key.name,
            crate::ALL_ENTITY_FAMILY,
            false,
            NativeCapabilityProvider::of::<T, _>(provider),
        );
    }
    /// Registers an entity capability provider ahead of the game's default for concrete `kind` or a family id.
    pub fn entity_capability_before_game<T: ?Sized + 'static, C: 'static>(
        &mut self,
        key: &EntityCapabilityKey<T, C>,
        kind: &str,
        provider: impl Fn(&mut dyn ServerHost, EntityRef, C) -> Option<Box<T>> + Send + Sync + 'static,
    ) {
        let provider: Arc<EntityProvider<T, C>> = Arc::new(provider);
        self.provide_entity_capability(
            key.name,
            kind,
            true,
            NativeCapabilityProvider::of::<T, _>(provider),
        );
    }
}

/// Registrar operations for entities.
pub trait EntitiesRegistrar {
    /// Attach `part`, of kind `kind`, to the entity type `entity`
    /// (`minecraft:zombie`, `mymod:golem`): its `register_goals` runs at every
    /// `Mob` construction of that type, and its `general_entity_tick` for one
    /// general row's authoritative tick (#792).
    fn attach_entity_part(&mut self, entity: &str, kind: &'static str, part: Arc<dyn EntityPart>);

    /// Record the state declaration of entity Part `part` on entity type `entity`, or refuse
    /// it (as the mod's registration refusal too): see `PartStateDeclaration::check` and
    /// `PartStateRefusal::StaleKey`. Mods reach it through `entity_part_with_state`.
    fn declare_entity_part_state(
        &mut self,
        entity: &str,
        part: &'static str,
        declaration: crate::PartStateDeclaration,
    ) -> Result<(), crate::EntityPartStateError>;

    /// Answer entity capability `name` for entity type `kind` with `provider`; mods reach it
    /// through `entity_capability`.
    fn provide_entity_capability(
        &mut self,
        name: &'static str,
        kind: &str,
        before_game: bool,
        provider: NativeCapabilityProvider,
    );
}
