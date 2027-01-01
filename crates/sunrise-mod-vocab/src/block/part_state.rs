//! Typed state a block entity Part keeps on each block entity of its type (#781, #796).
//!
//! The value lives in the block entity's own attachment map, the store every other
//! attachment uses: it saves with the chunk through the type's codec, is kept by
//! transactions, and goes with the block entity when it is removed, replaced or
//! unloaded. The Part object is shared behaviour and owns no instance's value.

use crate::*;
use std::{cell::RefCell, fmt};

/// A block entity Part's typed state: one value per block entity of the Part's type,
/// owned by the game, not by the Part or a mod's statics.
///
/// Implement it beside [`BlockEntityPart`] and attach the Part with
/// [`Registrar::block_entity_part_with_state`](crate::Registrar). `BlockEntityPart`
/// itself stays object-safe: this trait is only for the typed calls below.
///
/// ```rust,ignore
/// struct Press {
///     progress: AttachmentKey<u32>,
/// }
/// impl BlockEntityPartState for Press {
///     type Data = u32;
///     fn state_key(&self) -> &AttachmentKey<u32> {
///         &self.progress
///     }
/// }
/// // In a hook with `host: &mut dyn ServerHost` and the block entity's `entity`:
/// let done = self.edit_state(host, entity, |_, _tx, progress| {
///     *progress += 1;
///     *progress >= 200
/// })?;
/// ```
///
/// Reads take `&dyn Host` and lend a value from a snapshot. Edits take `&mut dyn ServerHost`, run in
/// their own nested transaction and store the new value only when the closure returns.
/// Every call first checks that `self.state_key()` belongs to the active installation and
/// that `entity` is still the block entity it named, in the level its handle names: a
/// replaced, removed or unloaded one refuses with [`PartStateError::Stale`]. A block entity
/// out of the world for its own tick still answers, through
/// [`BlockEntitiesHost::block_entity_identity`].
///
/// Server-side only for now: the state key must not sync, and a client's copy holds nothing
/// of it, so a client reads the default.
pub trait BlockEntityPartState: BlockEntityPart + Sized {
    /// The value each block entity of the Part's type keeps.
    type Data: Send + Sync + 'static;
    /// The issued attachment key this Part keeps its per-block-entity state under.
    /// Register its [`AttachmentDescriptor`](crate::AttachmentDescriptor) during
    /// [`Hooks::register`](crate::Hooks::register) (or look up another package's key with
    /// [`Registrar::attachment_key`](crate::Registrar)) and store it on the Part; without a
    /// persistence codec the value is kept for the session only.
    fn state_key(&self) -> &AttachmentKey<Self::Data>;

    /// Lend the block entity's value or its default. Inserts nothing.
    fn state<R>(
        &self,
        host: &dyn Host,
        entity: BlockEntityRef,
        read: impl FnOnce(&Self::Data) -> R,
    ) -> Result<R, PartStateError> {
        let key = self.state_key();
        read_state(host, entity, key, |value| match value {
            Some(value) => read(value),
            None => read(&key.descriptor().default_value()),
        })
    }

    /// Lend the block entity's value or `None`. Inserts nothing.
    fn state_existing<R>(
        &self,
        host: &dyn Host,
        entity: BlockEntityRef,
        read: impl FnOnce(Option<&Self::Data>) -> R,
    ) -> Result<R, PartStateError> {
        read_state(host, entity, self.state_key(), read)
    }

    /// The value through a read-only level, or its default. Inserts nothing.
    /// No chunk loading or loot generation; unloaded/stale holders fail, clients read the
    /// default. Owning game thread only, never reachable from worker-thread hook bodies.
    fn state_in<R>(
        &self,
        level: &dyn crate::LevelHost,
        entity: BlockEntityRef,
        read: impl FnOnce(&Self::Data) -> R,
    ) -> Result<R, PartStateError> {
        let key = self.state_key();
        read_block_state_in(level, entity, key, |value| match value {
            Some(value) => read(value),
            None => read(&key.descriptor().default_value()),
        })
    }
    /// The existing value through a read-only level, including tentative writes visible in
    /// its current transaction. No chunk loading or loot generation; unloaded/stale holders
    /// fail and clients return None. Owning game thread only, never reachable from
    /// worker-thread hook bodies.
    fn state_existing_in<R>(
        &self,
        level: &dyn crate::LevelHost,
        entity: BlockEntityRef,
        read: impl FnOnce(Option<&Self::Data>) -> R,
    ) -> Result<R, PartStateError> {
        read_block_state_in(level, entity, self.state_key(), read)
    }

    /// Changes the block entity's value with `edit`, starting from the default when it has
    /// none, and stores the result: see [`edit_part_state`]. If the host cannot open a
    /// transaction, returns [`PartStateError::Unavailable`] without calling `edit`.
    fn edit_state<R>(
        &self,
        host: &mut dyn ServerHost,
        entity: BlockEntityRef,
        edit: impl FnOnce(&mut dyn ServerHost, &TransactionContext, &mut Self::Data) -> R,
    ) -> Result<R, PartStateError>
    where
        Self::Data: Clone,
    {
        edit_part_state(host, entity, self.state_key(), edit)
    }

    /// Changes the block entity's value through a hook's level writer, journalled with the running write and readable via `state_in` in the same call.
    fn edit_state_in<R>(
        &self,
        level: &mut dyn crate::LevelWriteHost,
        entity: BlockEntityRef,
        edit: impl FnOnce(&mut Self::Data) -> R,
    ) -> Result<R, PartStateError>
    where
        Self::Data: Clone,
    {
        edit_part_state_in(level, entity, self.state_key(), edit)
    }
}

fn read_block_state_in<T: Send + Sync + 'static, R>(
    level: &dyn LevelHost,
    entity: BlockEntityRef,
    key: &AttachmentKey<T>,
    read: impl FnOnce(Option<&T>) -> R,
) -> Result<R, PartStateError> {
    let (checked, epoch) = key
        .live_with_epoch()
        .map_err(|error| attachment(key, error))?;
    level
        .block_entity_part_snapshot(entity, checked.namespace(), checked.name())?
        .query_checked(checked, epoch)
        .map_err(|error| attachment(key, error))?
        .get(
            level.attachment_read_scope(),
            AttachmentHolder::BlockEntity(entity),
            read,
        )
        .map_err(|error| match error {
            AttachmentRowError::Value(error) => attachment(key, error),
            _ => PartStateError::Stale,
        })
}

/// Why a block entity's or an entity's Part state could not be read or changed. Nothing was
/// stored.
///
/// This is a process-local access refusal, not a `Wire` type.
///
/// ```compile_fail,E0277
/// fn requires_wire<T: mod_api::wire::Wire>() {}
/// requires_wire::<mod_api::PartStateError>();
/// ```
// no wire: local Part state access refusal carrying static names and runtime states.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PartStateError {
    /// The handle names a block entity or an entity of another level than the one this host is in.
    OtherLevel,
    /// The holder was removed, replaced or unloaded, or its world closed: get a fresh
    /// handle. A reloaded holder keeps its saved value under a new handle. An entity that
    /// changed level without a player riding it is rebuilt under a new id, and its state goes
    /// with it: find it again by its UUID. Inside an action that is rolled back after the
    /// entity changed level, the state stays with the entity under its new id, and the old
    /// handle stays `Stale`.
    Stale,
    /// The entity is out of its level's lists for its own tick, so its state can't be reached
    /// until that tick ends.
    HolderBusy,
    /// An edit of this holder's same state is already running further up the call:
    /// the inner one is refused rather than overwritten by the outer one.
    Reentrant,
    /// Something else changed the value while the edit's closure ran; the edit stored
    /// nothing and its transaction was aborted.
    Changed,
    /// A transaction could not be opened on the host in the current phase.
    Unavailable,
    /// The edit ran, but the host rolled back its requested commit.
    CommitRefused,
    /// The attachment store refused the value: it does not decode (its saved bytes are
    /// kept) or the key holds another Rust type.
    Attachment {
        /// The state's namespace.
        namespace: &'static str,
        /// The state's name.
        name: &'static str,
        /// What the store said.
        error: AttachmentError,
    },
}

impl fmt::Display for PartStateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OtherLevel => f.write_str("the holder is in another level than this host"),
            Self::Stale => f.write_str("the holder was removed, replaced, unloaded or moved"),
            Self::HolderBusy => f.write_str("the entity is out of its level for its own tick"),
            Self::Reentrant => f.write_str("this holder's state is already being edited"),
            Self::Changed => f.write_str("the state changed while it was being edited"),
            Self::Unavailable => f.write_str("transactions are unavailable in the current phase"),
            Self::CommitRefused => f.write_str("the host refused to commit the state edit"),
            Self::Attachment {
                namespace,
                name,
                error,
            } => write!(f, "part state {namespace}:{name}: {error:?}"),
        }
    }
}

impl std::error::Error for PartStateError {}

/// Why a Part's state declaration was refused at registration.
///
/// This is a process-local registration refusal, not a `Wire` type.
///
/// ```compile_fail,E0277
/// fn requires_wire<T: mod_api::wire::Wire>() {}
/// requires_wire::<mod_api::PartStateRefusal>();
/// ```
// no wire: local Part state registration refusal carrying &'static str type names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PartStateRefusal {
    /// The state key's sync codec is set: Part state is not sent to clients yet.
    Sync,
    /// The state key's `copy_on_death` policy is set: a block entity has no death to copy across.
    CopyOnDeath,
    /// The state key was not issued by the active registration pass (for example, it was kept
    /// from a previous installation).
    StaleKey,
    /// The entity type keeps no entity Part state: a player, a vanilla family no entity part
    /// runs on, or no type at all. Decided once every type is known, when the game loads.
    EntityKind {
        /// The entity type id the Part was attached to.
        kind: &'static str,
        /// Why that type is refused.
        reason: &'static str,
    },
}

impl PartStateRefusal {
    /// What the refusal says, for a holder named `holder` (`block entities`, `entities`).
    pub(crate) fn describe(&self, f: &mut fmt::Formatter<'_>, holder: &str) -> fmt::Result {
        match self {
            Self::Sync => f.write_str("sync is not supported for part state yet"),
            Self::CopyOnDeath => write!(f, "copy_on_death does not apply to {holder}"),
            Self::StaleKey => {
                f.write_str("the attachment key was not issued in this registration pass")
            }
            Self::EntityKind { kind, reason } => write!(f, "entity type {kind}: {reason}"),
        }
    }
}

/// A Part with state could not be attached.
///
/// This is a process-local registration error, not a `Wire` type.
///
/// ```compile_fail,E0277
/// fn requires_wire<T: mod_api::wire::Wire>() {}
/// requires_wire::<mod_api::BlockEntityStateError>();
/// ```
// no wire: local block-entity Part registration error.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BlockEntityStateError {
    /// The Part itself was refused, as by `block_entity_part`.
    Part(BlockEntityPartError),
    /// Its state declaration was refused.
    State {
        /// The Part type.
        part: &'static str,
        /// The state's namespace.
        namespace: &'static str,
        /// The state's name.
        name: &'static str,
        /// The state's Rust type.
        data: &'static str,
        /// Why.
        reason: PartStateRefusal,
    },
}

impl fmt::Display for BlockEntityStateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::State {
            part,
            namespace,
            name,
            data,
            reason,
        } = self
        else {
            let Self::Part(error) = self else {
                unreachable!()
            };
            return error.fmt(f);
        };
        write!(
            f,
            "part {part}: state {namespace}:{name} of type {data} refused: "
        )?;
        reason.describe(f, "block entities")
    }
}

impl std::error::Error for BlockEntityStateError {}

impl From<BlockEntityPartError> for BlockEntityStateError {
    fn from(error: BlockEntityPartError) -> Self {
        Self::Part(error)
    }
}

/// One Part state declaration, as the registrar checks it.
// no wire: host-local registration record carrying an issued attachment key's identity; never crosses the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PartStateDeclaration {
    /// The state's namespace.
    pub namespace: &'static str,
    /// The state's name.
    pub name: &'static str,
    /// The state type's name, which a refusal names.
    pub data_name: &'static str,
    sync: bool,
    copy_on_death: bool,
    identity: crate::parts::AttachmentIdentity,
}

impl PartStateDeclaration {
    /// The declaration of `key`: what the issued key is erased to, for registration.
    pub fn of<T: Send + Sync + 'static>(key: &AttachmentKey<T>) -> Self {
        Self {
            namespace: key.namespace(),
            name: key.name(),
            data_name: std::any::type_name::<T>(),
            sync: key.is_synced(),
            copy_on_death: key.policy().copy_on_death,
            identity: key.identity(),
        }
    }

    /// Validate that the state is local to its owning holder.
    pub fn check(&self) -> Result<(), PartStateRefusal> {
        if self.sync {
            return Err(PartStateRefusal::Sync);
        }
        if self.copy_on_death {
            return Err(PartStateRefusal::CopyOnDeath);
        }
        Ok(())
    }

    /// The error refusing it for `reason`, for entity Part `part` attached to `kind`.
    pub fn refused_on_entity(
        &self,
        part: &'static str,
        kind: &'static str,
        reason: PartStateRefusal,
    ) -> crate::EntityPartStateError {
        crate::EntityPartStateError::State {
            part,
            kind,
            namespace: self.namespace,
            name: self.name,
            data: self.data_name,
            reason,
        }
    }

    /// The error refusing it for `reason`, for Part `part`.
    pub fn refused(&self, part: &'static str, reason: PartStateRefusal) -> BlockEntityStateError {
        BlockEntityStateError::State {
            part,
            namespace: self.namespace,
            name: self.name,
            data: self.data_name,
            reason,
        }
    }
}

/// Whether `record` is the exact registration that issued `declaration`'s attachment key.
// hidden: registrar admission check between sunrise-mod-vocab and sunrise-mod-api.
#[doc(hidden)]
pub fn part_state_matches_registration(
    declaration: &PartStateDeclaration,
    record: &RegisteredAttachment,
) -> bool {
    record.matches_identity(&declaration.identity)
}

/// A holder Part state is kept on: a scoped handle that a call checks against the host before
/// it reaches the holder's attachment map. Sealed: the game decides which holders keep it.
pub trait PartStateHolder: Copy + PartialEq + private::Sealed + 'static {
    /// Checks the handle against the holder it names now, and gives the level-relative holder
    /// its value is stored under.
    // hidden: the Part state core's own step; mods call `state` and `edit_state`
    #[doc(hidden)]
    fn part_state_holder(self, host: &dyn Host) -> Result<Holder, PartStateError>;
    /// The handle as the attachment index names it.
    // hidden: the Part state core's own step; mods call `state` and `edit_state`
    #[doc(hidden)]
    fn attachment_holder(self) -> AttachmentHolder;
    // hidden: the level a holder's value lives in where its coordinates alone do not name it
    #[doc(hidden)]
    fn attachment_level(self) -> Option<LevelRef> {
        None
    }
}

mod private {
    pub trait Sealed {}
    impl Sealed for crate::BlockEntityRef {}
    impl Sealed for crate::EntityRef {}
}

impl PartStateHolder for BlockEntityRef {
    fn part_state_holder(self, host: &dyn Host) -> Result<Holder, PartStateError> {
        if host.block_entity_identity(self.level, self.position) != Some(self) {
            return Err(PartStateError::Stale);
        }
        Ok(Holder::BlockEntity(self.position))
    }

    fn attachment_holder(self) -> AttachmentHolder {
        AttachmentHolder::BlockEntity(self)
    }

    fn attachment_level(self) -> Option<LevelRef> {
        Some(self.level)
    }
}

/// Runs `f` on `store` addressed in `level` (in place where the store has one level).
fn in_holder_level<R>(
    store: &mut dyn AttachmentStore,
    level: Option<LevelRef>,
    f: impl FnOnce(&mut dyn AttachmentStore) -> Result<R, AttachmentError>,
) -> Result<R, AttachmentError> {
    let mut f = Some(f);
    let mut out = None;
    let mut run = |store: &mut dyn AttachmentStore| {
        if let Some(f) = f.take() {
            out = Some(f(store));
        }
    };
    let scoped = match level {
        Some(level) => store.in_level(&level, &mut run)?,
        None => false,
    };
    if !scoped {
        run(store);
    }
    out.unwrap_or(Err(AttachmentError::MissingHolder))
}

fn attachment<T: 'static>(key: &AttachmentKey<T>, error: AttachmentError) -> PartStateError {
    match error {
        AttachmentError::MissingHolder => PartStateError::Stale,
        error => PartStateError::Attachment {
            namespace: key.namespace(),
            name: key.name(),
            error,
        },
    }
}

/// [`BlockEntityPartState::state_existing`] for any issued key.
pub fn read_state<H: PartStateHolder, T: Send + Sync + 'static, R>(
    host: &dyn Host,
    entity: H,
    key: &AttachmentKey<T>,
    read: impl FnOnce(Option<&T>) -> R,
) -> Result<R, PartStateError> {
    let (checked, epoch) = key
        .live_with_epoch()
        .map_err(|error| attachment(key, error))?;
    entity.part_state_holder(host)?;
    let query = host
        .attachment_query(&AttachmentCaptureKey::new(checked).with_level(entity.attachment_level()))
        .map_err(|error| attachment(key, error))?
        .query_checked(checked, epoch)
        .map_err(|error| attachment(key, error))?;
    let scope = host.attachment_read_scope();
    scope
        .and_then(|scope| query.get(scope, entity.attachment_holder(), read))
        .map_err(|error| match error {
            AttachmentRowError::Value(error) => attachment(key, error),
            _ => PartStateError::Stale,
        })
}

thread_local! {
    /// The edits running on this thread, innermost last.
    static EDITING: RefCell<Vec<(AttachmentHolder, &'static str, &'static str)>> =
        const { RefCell::new(Vec::new()) };
}

/// One running edit, taken off [`EDITING`] however the edit ends.
struct Editing;

impl Editing {
    fn enter<T: 'static>(
        entity: AttachmentHolder,
        key: &AttachmentKey<T>,
    ) -> Result<Self, PartStateError> {
        EDITING.with_borrow_mut(|editing| {
            let (namespace, name) = key.parts();
            let this = (entity, namespace, name);
            if editing.contains(&this) {
                return Err(PartStateError::Reentrant);
            }
            editing.push(this);
            Ok(Self)
        })
    }
}

impl Drop for Editing {
    fn drop(&mut self) {
        EDITING.with_borrow_mut(|editing| editing.pop());
    }
}

/// [`BlockEntityPartState::edit_state`] or [`crate::EntityPartState::edit_state`] for any issued
/// key.
///
/// Runs in a transaction of its own, nested in the open one if any: the value is read
/// (decoded once from its saved form, or the default when absent), lent to `edit` as a
/// copy alongside the transaction context, with no store borrow held. It is stored back
/// after `edit` returns if `entity` still names the same holder and nothing replaced the value.
/// Otherwise, the transaction aborts with everything `edit` wrote and the old value stays, with
/// its saved bytes. A panic in `edit` aborts it too. An undecodable saved value refuses before
/// `edit` runs and is kept as it was. An edit of the same holder and key from inside `edit` is
/// refused.
///
/// The closure's output is not a commit vote: if `R` is a `Result`, returning
/// `Err` as that result does not abort the edit. For fallible edits, call from an
/// enclosing [`HostTransaction::transaction`] and propagate the error there.
pub fn edit_part_state<H: PartStateHolder, T: Clone + Send + Sync + 'static, R>(
    host: &mut dyn ServerHost,
    entity: H,
    key: &AttachmentKey<T>,
    edit: impl FnOnce(&mut dyn ServerHost, &TransactionContext, &mut T) -> R,
) -> Result<R, PartStateError> {
    let checked = key.live().map_err(|error| attachment(key, error))?;
    let _editing = Editing::enter(entity.attachment_holder(), key)?;
    let level = entity.attachment_level();
    match host.transaction(|host, tx| {
        let at = entity.part_state_holder(host)?;
        let (current, revision) = in_holder_level(host.attachments(), level, |store| {
            let current = checked.get_existing(store, at, |value| value.cloned())?;
            // Retain only the opaque binding identity across the edit, not the value.
            Ok((current, checked.binding_revision(store, at)?))
        })
        .map_err(|error| attachment(key, error))?;
        let mut value = current.unwrap_or_else(|| checked.default_value());
        let answer = edit(host, tx, &mut value);
        let checked = key.live().map_err(|error| attachment(key, error))?;
        let at = entity.part_state_holder(host)?;
        let unchanged = in_holder_level(host.attachments(), level, |store| {
            if checked.binding_revision(store, at)? != revision {
                return Ok(false);
            }
            checked.set(store, at, value)?;
            Ok(true)
        })
        .map_err(|error| attachment(key, error))?;
        if !unchanged {
            return Err(PartStateError::Changed);
        }
        Ok(answer)
    }) {
        Ok(answer) => Ok(answer),
        Err(crate::TransactionError::Aborted(error)) => Err(error),
        Err(crate::TransactionError::InvalidContext | crate::TransactionError::Unavailable) => {
            Err(PartStateError::Unavailable)
        }
        Err(crate::TransactionError::CommitRefused) => Err(PartStateError::CommitRefused),
    }
}

/// Edits a block entity's Part state through a hook's level writer without opening a nested transaction.
fn edit_part_state_in<T: Clone + Send + Sync + 'static, R>(
    level: &mut dyn crate::LevelWriteHost,
    entity: BlockEntityRef,
    key: &AttachmentKey<T>,
    edit: impl FnOnce(&mut T) -> R,
) -> Result<R, PartStateError> {
    let checked = key.live().map_err(|error| attachment(key, error))?;
    let _editing = Editing::enter(AttachmentHolder::BlockEntity(entity), key)?;
    let at = level.block_entity_part_holder(entity)?;
    let current = checked
        .get_existing(level.attachments(), at, |value| value.cloned())
        .map_err(|error| attachment(key, error))?;
    let revision = checked
        .binding_revision(level.attachments(), at)
        .map_err(|error| attachment(key, error))?;
    let mut value = current.unwrap_or_else(|| checked.default_value());
    let answer = edit(&mut value);
    let checked = key.live().map_err(|error| attachment(key, error))?;
    let at = level.block_entity_part_holder(entity)?;
    let now = checked
        .binding_revision(level.attachments(), at)
        .map_err(|error| attachment(key, error))?;
    if revision != now {
        return Err(PartStateError::Changed);
    }
    checked
        .set(level.attachments(), at, value)
        .map_err(|error| attachment(key, error))?;
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A level writer over one block entity and a real attachment store for unit testing without a game.
    struct WriteLevel {
        level: crate::LevelRef,
        holder: Option<BlockEntityRef>,
        loaned: bool,
        attachments: crate::Attachments,
    }

    impl WriteLevel {
        fn new(entity: BlockEntityRef) -> Self {
            Self {
                level: entity.level,
                holder: Some(entity),
                loaned: false,
                attachments: crate::Attachments::default(),
            }
        }

        fn stored(&mut self, key: &AttachmentKey<i32>, entity: BlockEntityRef) -> Option<i32> {
            key.live()
                .unwrap()
                .get_existing(
                    &mut self.attachments,
                    Holder::BlockEntity(entity.position),
                    |value| value.cloned(),
                )
                .unwrap()
        }
    }

    impl LevelHost for WriteLevel {
        fn dimension(&self) -> Option<crate::DimensionKey> {
            Some(self.level.dimension())
        }

        fn block_entity(&self, pos: [i32; 3]) -> Option<BlockEntityRef> {
            (!self.loaned)
                .then_some(self.holder)
                .flatten()
                .filter(|entity| entity.position == pos)
        }

        fn block_entity_part_holder(
            &self,
            entity: BlockEntityRef,
        ) -> Result<Holder, PartStateError> {
            if self.level != entity.level {
                return Err(PartStateError::OtherLevel);
            }
            if self.holder != Some(entity) {
                return Err(PartStateError::Stale);
            }
            Ok(Holder::BlockEntity(entity.position))
        }

        fn block_entity_data(&self, _: BlockEntityRef) -> Option<Compound> {
            None
        }
    }

    impl LevelRandomHost for WriteLevel {
        fn attachments(&mut self) -> &mut dyn AttachmentStore {
            &mut self.attachments
        }
    }

    impl LevelTicksHost for WriteLevel {}

    impl LevelWriteHost for WriteLevel {}

    /// A Part that keeps an answer to a neighbour change in its block entity.
    struct Machine {
        answer: AttachmentKey<i32>,
    }

    #[mod_api::sunrise_part]
    impl BlockPart for Machine {}

    #[mod_api::sunrise_part]
    impl BlockEntityPart for Machine {}

    impl BlockEntityPartState for Machine {
        type Data = i32;
        fn state_key(&self) -> &AttachmentKey<i32> {
            &self.answer
        }
    }

    fn key(sync: bool, copy_on_death: bool, codec: bool) -> AttachmentKey<i32> {
        const CODEC: AttachmentCodec<i32> = AttachmentCodec {
            encode: |_, _| Ok(Some(Compound::new())),
            decode: |_, _| Ok(0),
        };
        const SYNC_CODEC: AttachmentSyncCodec<i32> = AttachmentSyncCodec {
            encode: |_, _, _| Ok(Some(Compound::new())),
            decode: |_, _| Ok(0),
        };
        let mut descriptor = AttachmentDescriptor::new("test:state", || 0);
        if codec {
            descriptor = descriptor.serialize(CODEC);
        }
        if sync {
            descriptor = descriptor.sync(SYNC_CODEC);
        }
        if copy_on_death {
            descriptor = descriptor.copy_on_death();
        }
        crate::parts::registered_attachment_fixture("test", descriptor).1
    }

    #[test]
    fn declarations_refuse_sync_and_copy_on_death() {
        let check = |key: &AttachmentKey<i32>| PartStateDeclaration::of(key).check();
        assert_eq!(check(&key(false, false, true)), Ok(()));
        assert_eq!(check(&key(false, false, false)), Ok(()));
        assert_eq!(check(&key(true, false, true)), Err(PartStateRefusal::Sync));
        assert_eq!(check(&key(true, false, false)), Err(PartStateRefusal::Sync));
        assert_eq!(
            check(&key(false, true, true)),
            Err(PartStateRefusal::CopyOnDeath)
        );
    }

    #[test]
    fn read_and_edit_part_state_refuse_stale_keys() {
        let first = crate::parts::install_attachment_fixture(
            "test",
            AttachmentDescriptor::new("test:state", || 0_i32),
        );
        let _second = crate::parts::install_attachment_fixture(
            "test",
            AttachmentDescriptor::new("test:state", || 0_i32),
        );
        let mut host = crate::testing::FakeHost::default();
        let entity = BlockEntityRef {
            level: host.level.level(),
            position: [0, 64, 0],
            generation: 1,
        };
        let expected = Err(PartStateError::Attachment {
            namespace: "test",
            name: "state",
            error: AttachmentError::StaleKey,
        });
        assert_eq!(
            read_state(&host, entity, &first, |value| value.cloned()),
            expected
        );
        assert_eq!(
            edit_part_state(&mut host, entity, &first, |_, _tx, _| panic!("ran")),
            expected
        );
    }

    #[test]
    fn a_level_writer_stores_its_block_entitys_state_or_refuses_the_handle() {
        let answer = crate::parts::install_attachment_fixture(
            "machine",
            AttachmentDescriptor::new("machine:answer", || 0_i32),
        );
        let machine = Machine {
            answer: answer.clone(),
        };
        let host = crate::testing::FakeHost::default();
        let entity = BlockEntityRef {
            level: host.level.level(),
            position: [0, 64, 0],
            generation: 1,
        };
        let mut level = WriteLevel::new(entity);

        // The value starts from the default, and the writer's own store holds it.
        assert_eq!(
            machine.edit_state_in(&mut level, entity, |n| *n += 5),
            Ok(())
        );
        assert_eq!(level.stored(&answer, entity), Some(5));
        assert_eq!(
            machine.edit_state_in(&mut level, entity, |n| {
                *n += 1;
                *n
            }),
            Ok(6)
        );
        assert_eq!(level.stored(&answer, entity), Some(6));

        // A handle that no longer names the block entity there runs no edit and stores nothing.
        level.holder = None;
        let mut ran = false;
        assert_eq!(
            machine.edit_state_in(&mut level, entity, |_| ran = true),
            Err(PartStateError::Stale)
        );
        assert!(!ran, "a refused handle runs no edit");
        level.holder = Some(BlockEntityRef {
            generation: 2,
            ..entity
        });
        assert_eq!(
            machine.edit_state_in(&mut level, entity, |n| *n = 9),
            Err(PartStateError::Stale)
        );
        assert_eq!(level.stored(&answer, entity), Some(6));

        // A handle from another level answers only in its own.
        let elsewhere = BlockEntityRef {
            level: crate::testing::FakeLevel::new("minecraft:the_nether").level(),
            ..entity
        };
        assert_eq!(
            machine.edit_state_in(&mut level, elsewhere, |n| *n = 9),
            Err(PartStateError::OtherLevel)
        );
        assert_eq!(level.stored(&answer, entity), Some(6));

        // Stale handles from a prior open of the same dimension report `OtherLevel` on both occupied and empty cells.
        let prior_epoch = BlockEntityRef {
            level: crate::LevelRef::with_generation(
                crate::WorldEpoch::new(entity.level.epoch().0 + 1),
                entity.level.dimension(),
                entity.level.generation(),
            ),
            ..entity
        };
        let prior_open = BlockEntityRef {
            level: crate::LevelRef::with_generation(
                entity.level.epoch(),
                entity.level.dimension(),
                entity.level.generation() + 1,
            ),
            ..entity
        };
        level.holder = Some(entity);
        for stale_level in [prior_epoch, prior_open] {
            assert_eq!(
                machine.edit_state_in(&mut level, stale_level, |n| *n = 9),
                Err(PartStateError::OtherLevel)
            );
        }
        level.holder = None;
        for stale_level in [prior_epoch, prior_open] {
            assert_eq!(
                machine.edit_state_in(&mut level, stale_level, |n| *n = 9),
                Err(PartStateError::OtherLevel)
            );
        }

        // A temporarily loaned live block entity is absent from `block_entity(pos)` but keeps its live identity and accepts edits.
        level.holder = Some(entity);
        level.loaned = true;
        assert_eq!(level.block_entity(entity.position), None);
        assert_eq!(
            machine.edit_state_in(&mut level, entity, |n| *n = 11),
            Ok(())
        );
        assert_eq!(level.stored(&answer, entity), Some(11));
    }
}
