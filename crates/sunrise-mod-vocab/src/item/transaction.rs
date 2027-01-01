//! `host.transaction` (#41 §7): NeoForge 26.3's `Transaction` and `SnapshotJournal`. Changes made
//! through the capability helpers or enlisted [`SnapshotJournal`] stores inside one are kept and
//! made final only when the outermost transaction commits; an abort puts back everything its
//! closure changed.
use crate::{ItemPlace, ItemStack, ServerHost, StackWriteError};
use std::{
    any::Any,
    collections::{HashSet, VecDeque},
    fmt,
    marker::PhantomData,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    rc::Rc,
    sync::Arc,
};

// no wire: only the host can lend this thread-bound authority over a live journal.
/// A loan of write authority in one open transaction, as NeoForge's `TransactionContext`.
/// Pass this loan and the accompanying server host to handler, item-place and world fluid
/// writes. It cannot close the transaction, be encoded as payload data, or outlive the
/// callback it was lent to. A live loan from another host or an enclosing ancestor frame is
/// not authority for the innermost open transaction on this host.
// exhaustive: its fields are private, so mods cannot build or destructure it.
pub struct TransactionContext {
    frame: TransactionFrame,
    _thread: PhantomData<Rc<()>>,
}

impl TransactionContext {
    /// The nesting depth at which this context was lent: zero at the root, plus one per
    /// enclosing transaction. Depth alone cannot identify a frame or journal.
    pub fn depth(&self) -> usize {
        self.frame.depth
    }
}

impl fmt::Debug for TransactionContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransactionContext")
            .field("depth", &self.depth())
            .finish_non_exhaustive()
    }
}

// no wire: process-local identity of a journal frame.
/// A key for the host that owns a journal frame, not a write capability or close handle.
// hidden: the game's side of TransactionContext, re-exported through `__private`.
// exhaustive: opaque hidden handle with private fields, constructed only via TransactionFrame::new.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransactionFrame {
    journal: usize,
    sequence: u64,
    depth: usize,
}

impl TransactionFrame {
    /// Mints a frame identity scoped to `journal` (a live non-ZST address unique to the
    /// owning journal), monotonically increasing `sequence`, and nesting `depth`.
    pub fn new(journal: usize, sequence: u64, depth: usize) -> Self {
        Self {
            journal,
            sequence,
            depth,
        }
    }

    /// The depth at which this frame was installed.
    pub fn depth(self) -> usize {
        self.depth
    }

    /// Whether the loan came from this journal frame.
    pub fn matches(self, context: &TransactionContext) -> bool {
        self == context.frame
    }

    /// Lends write authority without handing out an owned context.
    pub fn lend<T>(self, f: impl for<'loan> FnOnce(&'loan TransactionContext) -> T) -> T {
        f(&TransactionContext {
            frame: self,
            _thread: PhantomData,
        })
    }
}

// no wire: observes the process-local transaction journal.
/// A read-only observation of the host's journal phase (`Transaction.Lifecycle`), returned by
/// [`transaction_lifecycle`](crate::prelude::ModStateServerHost::transaction_lifecycle).
/// It is not a write or close capability or a Wire payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransactionLifecycle {
    /// No transaction is open.
    None,
    /// A transaction is open and none is closing.
    Open,
    /// A nested transaction is closing: committing into the one around it, or aborting.
    Closing,
    /// The outermost transaction is closing. On commit, effects such as `contents_changed`
    /// and block updates run after its frame has been removed.
    RootClosing,
}

// no wire: local transaction authority refusal, not a mod boundary payload.
// exhaustive: unit error marker carrying no fields.
/// The supplied [`TransactionContext`] does not name the innermost open transaction on this host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidTransactionContext;

impl fmt::Display for InvalidTransactionContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid transaction context")
    }
}

impl std::error::Error for InvalidTransactionContext {}

impl<E> From<InvalidTransactionContext> for TransactionError<E> {
    fn from(_: InvalidTransactionContext) -> Self {
        Self::InvalidContext
    }
}

impl From<InvalidTransactionContext> for crate::StorageError {
    fn from(_: InvalidTransactionContext) -> Self {
        Self::InvalidContext
    }
}

/// A mod-owned store that joins a host's open [`HostTransaction::transaction`]
/// (NeoForge 26.3's `SnapshotJournal`).
///
/// Call [`update_snapshots`](SnapshotJournal::update_snapshots) right before mutating the store
/// inside a transaction. The coordinator validates that `tx` is the innermost open frame on
/// `host` and takes at most one snapshot per store instance per frame.
///
/// - On abort (error or unwind), [`revert_to_snapshot`](SnapshotJournal::revert_to_snapshot)
///   restores the entry state of that frame.
/// - On a child commit, the parent keeps its older snapshot if it already had one, or adopts
///   the child's snapshot otherwise. Superseded snapshots are released by Rust's `Drop`.
/// - Only a successful root commit calls [`on_root_commit`](SnapshotJournal::on_root_commit),
///   after the root frame has closed, so callbacks may open a fresh root transaction on `host`.
///   An already-queued journal keeps its earliest original state and is not queued a second time;
///   once dequeued to run its callback, a subsequent root transaction may queue it again.
///
/// Journals revert in the order they were enlisted in a frame, innermost frame first. A panic in
/// `revert_to_snapshot` or `on_root_commit` does not stop the other journals; the first panic is
/// re-raised afterwards.
///
/// Implementations must not hold a borrowed store lock across `update_snapshots`,
/// `revert_to_snapshot`, or `on_root_commit`.
pub trait SnapshotJournal: 'static {
    /// Owned before-image sufficient to roll back writes made after [`Self::create_snapshot`].
    type Snapshot: 'static;

    /// Captures a snapshot of this store's current state.
    fn create_snapshot(&self) -> Self::Snapshot;

    /// Restores this store's state to `snapshot`.
    fn revert_to_snapshot(&self, snapshot: Self::Snapshot);

    /// Called after the outermost transaction commits and its frame has closed.
    /// `original_snapshot` is the earliest snapshot captured before the committed writes.
    fn on_root_commit(&self, _original_snapshot: Self::Snapshot, _host: &mut dyn ServerHost) {}

    /// Enlists this store in the host's innermost open transaction, taking a snapshot if this
    /// store does not already have one at the current depth.
    ///
    /// Returns `Err(InvalidTransactionContext)` without calling [`Self::create_snapshot`] when
    /// `tx` does not name the innermost open frame on `host`.
    fn update_snapshots(
        self: &Arc<Self>,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
    ) -> Result<(), InvalidTransactionContext>
    where
        Self: Sized,
    {
        let id = SnapshotJournalId::of(self);
        let mut capture = || SnapshotEntry::capture(Arc::clone(self));
        host.enlist_snapshot_journal(tx, id, &mut capture)
    }
}

// no wire: process-local root-commit callback journal, not a mod boundary payload.
// exhaustive: wraps a single callback closure with private field.
/// A [`SnapshotJournal`] with snapshot `()` and a no-op restore that invokes a callback after
/// a successful root commit (NeoForge 26.3's `RootCommitJournal`).
///
/// Enlist it via [`SnapshotJournal::update_snapshots`] just like any other journal: it shares
/// the same per-frame deduplication and root-commit queue semantics.
pub struct RootCommitJournal<F>(F);

impl<F: Fn(&mut dyn ServerHost) + 'static> RootCommitJournal<F> {
    /// Creates a new root-commit journal wrapping `callback` in an [`Arc`] ready for
    /// [`SnapshotJournal::update_snapshots`].
    pub fn new(callback: F) -> Arc<Self> {
        Arc::new(Self(callback))
    }
}

impl<F: Fn(&mut dyn ServerHost) + 'static> SnapshotJournal for RootCommitJournal<F> {
    type Snapshot = ();

    fn create_snapshot(&self) {}

    fn revert_to_snapshot(&self, (): ()) {}

    fn on_root_commit(&self, (): (), host: &mut dyn ServerHost) {
        (self.0)(host);
    }
}

// no wire: process-local identity of an enlisted snapshot journal.
// hidden: engine/fake-host coordinator key, re-exported through `__private`.
// exhaustive: opaque hidden handle with private field.
/// Process-local identity of a live [`SnapshotJournal`] instance while kept alive by its [`Arc`].
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SnapshotJournalId(usize);

impl SnapshotJournalId {
    /// Derives a unique identity from `journal`'s live heap allocation address.
    pub fn of<J: SnapshotJournal>(journal: &Arc<J>) -> Self {
        Self(Arc::as_ptr(journal).cast::<()>() as usize)
    }
}

trait ErasedSnapshot: 'static {
    fn revert(self: Box<Self>);
    fn on_root_commit(self: Box<Self>, host: &mut dyn ServerHost);
}

struct TypedSnapshot<J: SnapshotJournal> {
    journal: Arc<J>,
    snapshot: J::Snapshot,
}

impl<J: SnapshotJournal> ErasedSnapshot for TypedSnapshot<J> {
    fn revert(self: Box<Self>) {
        let TypedSnapshot { journal, snapshot } = *self;
        journal.revert_to_snapshot(snapshot);
    }

    fn on_root_commit(self: Box<Self>, host: &mut dyn ServerHost) {
        let TypedSnapshot { journal, snapshot } = *self;
        journal.on_root_commit(snapshot, host);
    }
}

// no wire: owned erased snapshot participant kept until transaction settlement.
// hidden: engine/fake-host coordinator entry, re-exported through `__private`.
// exhaustive: opaque hidden wrapper with private field.
/// One enlisted [`SnapshotJournal`] instance paired with its owned before-image snapshot.
#[doc(hidden)]
pub struct SnapshotEntry(Box<dyn ErasedSnapshot>);

impl SnapshotEntry {
    /// Captures a snapshot from `journal` and keeps both the store handle and snapshot owned.
    pub fn capture<J: SnapshotJournal>(journal: Arc<J>) -> Self {
        let snapshot = journal.create_snapshot();
        Self(Box::new(TypedSnapshot { journal, snapshot }))
    }

    fn revert(self) {
        self.0.revert();
    }

    fn on_root_commit(self, host: &mut dyn ServerHost) {
        self.0.on_root_commit(host);
    }
}

impl fmt::Debug for SnapshotEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotEntry").finish_non_exhaustive()
    }
}

fn drop_panic_payload(payload: Box<dyn Any + Send>) {
    if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
        std::mem::forget(secondary);
    }
}

/// Propagates the first settlement panic after all remaining journals have settled, without
/// double-panicking when already unwinding.
// hidden: engine-side settlement helper called by the game after journals settle; not a mod surface.
#[doc(hidden)]
pub fn resume_settlement_panic(panic: Option<Box<dyn Any + Send>>) {
    if let Some(payload) = panic {
        if std::thread::panicking() {
            drop_panic_payload(payload);
        } else {
            resume_unwind(payload);
        }
    }
}

// no wire: per-frame list of enlisted snapshot journal entries.
// hidden: engine/fake-host frame state, re-exported through `__private`.
// exhaustive: opaque hidden struct with private fields.
/// Mod [`SnapshotJournal`] participants enlisted at one open transaction depth.
#[doc(hidden)]
#[derive(Default)]
pub struct SnapshotJournalFrame {
    entries: Vec<(SnapshotJournalId, SnapshotEntry)>,
    seen: HashSet<SnapshotJournalId>,
}

impl fmt::Debug for SnapshotJournalFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotJournalFrame")
            .field("count", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl SnapshotJournalFrame {
    /// Whether no journal is enlisted at this depth.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Enlists `id` at this depth, invoking `capture` only if `id` is not yet present here.
    pub fn enlist(&mut self, id: SnapshotJournalId, capture: &mut dyn FnMut() -> SnapshotEntry) {
        if self.seen.contains(&id) {
            return;
        }
        let entry = capture();
        if self.seen.insert(id) {
            self.entries.push((id, entry));
        }
    }

    /// Merges a committed child frame into this parent: keeps the parent's older snapshot when
    /// present, or adopts the child's otherwise. Superseded child snapshots drop here.
    pub fn merge_child(&mut self, child: Self) {
        for (id, entry) in child.entries {
            if self.seen.insert(id) {
                self.entries.push((id, entry));
            }
        }
    }

    /// Reverts every participant in this frame, isolating panics so every remaining journal still
    /// settles. Returns the first panic payload, if any, for [`resume_settlement_panic`].
    pub fn abort(self) -> Option<Box<dyn Any + Send>> {
        let mut first_panic: Option<Box<dyn Any + Send>> = None;
        for (_, entry) in self.entries {
            if let Err(payload) = catch_unwind(AssertUnwindSafe(move || entry.revert())) {
                if first_panic.is_none() {
                    first_panic = Some(payload);
                } else {
                    drop_panic_payload(payload);
                }
            }
        }
        first_panic
    }
}

// no wire: process-local root-commit queue for enlisted snapshot journals.
// hidden: engine/fake-host coordinator state, re-exported through `__private`.
// exhaustive: opaque hidden struct with private fields.
/// Host-local root-commit queue for [`SnapshotJournal`] participants (NeoForge's
/// `TransactionManager.rootCommitQueue`).
#[doc(hidden)]
#[derive(Default)]
pub struct SnapshotJournalCoordinator {
    root_queue: VecDeque<(SnapshotJournalId, SnapshotEntry)>,
    queued_ids: HashSet<SnapshotJournalId>,
    processing_root_queue: bool,
}

impl fmt::Debug for SnapshotJournalCoordinator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotJournalCoordinator")
            .field("queued", &self.root_queue.len())
            .field("processing", &self.processing_root_queue)
            .finish_non_exhaustive()
    }
}

impl SnapshotJournalCoordinator {
    /// Queues a committed root frame's participants. A journal already pending in the queue keeps
    /// its earliest original snapshot and is not queued a second time.
    pub fn enqueue_root_commit(&mut self, frame: SnapshotJournalFrame) {
        for (id, entry) in frame.entries {
            if self.queued_ids.insert(id) {
                self.root_queue.push_back((id, entry));
            }
        }
    }

    fn begin_root_drain(&mut self) -> bool {
        if self.processing_root_queue {
            return false;
        }
        self.processing_root_queue = true;
        true
    }

    fn pop_next_root_commit(&mut self) -> Option<SnapshotEntry> {
        let (id, entry) = self.root_queue.pop_front()?;
        self.queued_ids.remove(&id);
        Some(entry)
    }

    fn end_root_drain(&mut self) {
        self.processing_root_queue = false;
    }
}

/// Internal helper that projects a host's [`SnapshotJournalCoordinator`] without forcing
/// higher-ranked `'static` bounds on generic snapshot state in test journals.
// hidden: engine-side projection of the host's journal coordinator; not a mod surface.
#[doc(hidden)]
pub trait SnapshotCoordinatorAccess<H> {
    fn coordinator<'a>(&'a mut self, host: &'a mut H) -> &'a mut SnapshotJournalCoordinator;
}

impl<H, F> SnapshotCoordinatorAccess<H> for F
where
    F: FnMut(&mut H) -> &mut SnapshotJournalCoordinator,
{
    fn coordinator<'a>(&'a mut self, host: &'a mut H) -> &'a mut SnapshotJournalCoordinator {
        self(host)
    }
}

/// Drains queued [`SnapshotJournal::on_root_commit`] callbacks after a root frame has closed.
/// Matches NeoForge's `TransactionManager.processRootCommitQueue`: nested root commits append to
/// the active drain rather than draining reentrantly, and a panicking callback does not stop
/// remaining queued journals from running.
// hidden: engine-side drain of the root-commit journals, called by the game around a transaction; not a mod surface.
#[doc(hidden)]
pub fn drain_root_commits<H: ServerHost>(
    host: &mut H,
    mut coordinator: impl SnapshotCoordinatorAccess<H>,
) {
    if !coordinator.coordinator(host).begin_root_drain() {
        return;
    }
    struct DrainGuard<'a, H, F: SnapshotCoordinatorAccess<H>> {
        host: &'a mut H,
        coordinator: F,
    }
    impl<H, F: SnapshotCoordinatorAccess<H>> Drop for DrainGuard<'_, H, F> {
        fn drop(&mut self) {
            self.coordinator.coordinator(self.host).end_root_drain();
        }
    }
    let mut guard = DrainGuard { host, coordinator };
    let mut first_panic: Option<Box<dyn Any + Send>> = None;
    while let Some(entry) = guard
        .coordinator
        .coordinator(guard.host)
        .pop_next_root_commit()
    {
        let host_dyn: &mut dyn ServerHost = &mut *guard.host;
        if let Err(payload) = catch_unwind(AssertUnwindSafe(move || entry.on_root_commit(host_dyn)))
        {
            if first_panic.is_none() {
                first_panic = Some(payload);
            } else {
                drop_panic_payload(payload);
            }
        }
    }
    drop(guard);
    resume_settlement_panic(first_panic);
}

// no wire: local admission refusal, not a mod boundary payload.
// exhaustive: unit error marker carrying no fields.
/// There is no open transaction this caller can borrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransactionUnavailable;

impl fmt::Display for TransactionUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("no current transaction is available")
    }
}

impl std::error::Error for TransactionUnavailable {}

// no wire: local scope settlement, not a mod boundary payload.
// exhaustive: all scoped transaction failure outcomes (failed to open, or rolled back on commit).
/// A host could not open a transaction, or refused it during commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionScopeError {
    /// The callback did not run.
    Unavailable,
    /// The callback requested commit, but its writes were rolled back.
    CommitRefused,
}

impl fmt::Display for TransactionScopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "transaction unavailable in the current phase",
            Self::CommitRefused => "transaction commit refused; changes rolled back",
        })
    }
}

impl std::error::Error for TransactionScopeError {}

// no wire: the error belongs to a local closure and can contain any Rust type.
// exhaustive: all transaction refusal and callback failure outcomes.
/// Why [`HostTransaction::transaction`] did not commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionError<E> {
    /// The supplied context does not identify the innermost open transaction on this host.
    InvalidContext,
    /// The host could not open a transaction. The closure was not called.
    Unavailable,
    /// The closure returned `Ok`, but the host refused the commit and rolled back its writes.
    CommitRefused,
    /// The closure returned this error. Its writes were rolled back.
    Aborted(E),
}

impl<E> From<TransactionScopeError> for TransactionError<E> {
    fn from(error: TransactionScopeError) -> Self {
        match error {
            TransactionScopeError::Unavailable => Self::Unavailable,
            TransactionScopeError::CommitRefused => Self::CommitRefused,
        }
    }
}

impl<E> TransactionError<TransactionError<E>> {
    pub(crate) fn flatten(self) -> TransactionError<E> {
        match self {
            Self::InvalidContext => TransactionError::InvalidContext,
            Self::Unavailable => TransactionError::Unavailable,
            Self::CommitRefused => TransactionError::CommitRefused,
            Self::Aborted(inner) => inner,
        }
    }
}

impl<E: fmt::Display> fmt::Display for TransactionError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidContext => f.write_str("invalid transaction context"),
            Self::Unavailable => TransactionScopeError::Unavailable.fmt(f),
            Self::CommitRefused => TransactionScopeError::CommitRefused.fmt(f),
            Self::Aborted(error) => error.fmt(f),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for TransactionError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidContext | Self::Unavailable | Self::CommitRefused => None,
            Self::Aborted(error) => Some(error),
        }
    }
}

impl<E> crate::NoBackend for TransactionError<E> {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}

// no wire: a local scratch transaction refusal, not a mod boundary payload.
// exhaustive: transaction refusal or rejected initial stack.
/// Why this host refused a scratch item-place scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScratchScopeError {
    /// The host could not open or commit the transaction.
    Transaction(TransactionScopeError),
    /// The initial stack did not pass the game's write validation.
    Stack(StackWriteError),
}

impl fmt::Display for ScratchScopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transaction(error) => error.fmt(f),
            Self::Stack(error) => write!(f, "invalid scratch stack: {error:?}"),
        }
    }
}

impl std::error::Error for ScratchScopeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transaction(error) => Some(error),
            Self::Stack(_) => None,
        }
    }
}

// no wire: the error belongs to a local closure and can contain any Rust type.
// exhaustive: all scratch loan refusal and callback failure outcomes.
/// Why [`HostTransaction::scratch_stack`] or [`HostTransaction::scratch_slots`] did not commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScratchError<E> {
    /// The host could not open a transaction. The closure was not called.
    Unavailable,
    /// The initial stack did not pass the game's write validation. The closure was not called.
    Stack(StackWriteError),
    /// The closure returned `Ok`, but the host refused the commit and rolled back its writes.
    CommitRefused,
    /// The closure returned this error. Its writes were rolled back.
    Aborted(E),
}

impl<E: fmt::Display> fmt::Display for ScratchError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => TransactionScopeError::Unavailable.fmt(f),
            Self::CommitRefused => TransactionScopeError::CommitRefused.fmt(f),
            Self::Stack(error) => write!(f, "invalid scratch stack: {error:?}"),
            Self::Aborted(error) => error.fmt(f),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for ScratchError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unavailable | Self::CommitRefused | Self::Stack(_) => None,
            Self::Aborted(error) => Some(error),
        }
    }
}

/// Combine the host's actual settlement with the callback's typed result.
pub(crate) fn finish_scope<T, E>(
    settled: Result<bool, TransactionScopeError>,
    outcome: Option<Result<T, E>>,
) -> Result<T, TransactionError<E>> {
    let committed = settled.map_err(TransactionError::from)?;
    match outcome {
        Some(Ok(value)) if committed => Ok(value),
        Some(Ok(_)) => Err(TransactionError::CommitRefused),
        Some(Err(error)) => Err(TransactionError::Aborted(error)),
        None => Err(TransactionError::Unavailable),
    }
}

/// Transactions are available only on the logical server. Both the host and the context are
/// lent to the callback; neither can escape it.
///
/// ```
/// use mod_api::{
///     BlockEntityError, BlockEntityRef, HostTransaction, ServerHost, TransactionError,
/// };
/// fn write(host: &mut dyn ServerHost, block: BlockEntityRef) {
///     let _: Result<(), TransactionError<BlockEntityError>> = host.transaction(|host, _tx| {
///         block.set_changed(host)?;
///         Ok(())
///     });
/// }
/// ```
/// ```compile_fail
/// use mod_api::{BlockEntityError, BlockEntityRef, Host, HostTransaction, TransactionError};
/// fn write(host: &mut dyn Host, block: BlockEntityRef) {
///     let _: Result<(), TransactionError<BlockEntityError>> = host.transaction(|host, _tx| {
///         block.set_changed(host)?;
///         Ok(())
///     });
/// }
/// ```
/// ```compile_fail
/// use mod_api::{ClientHost, HostTransaction, TransactionError};
/// fn client(host: &mut dyn ClientHost) {
///     let _: Result<(), TransactionError<()>> = host.transaction(|_, _| Ok(()));
/// }
/// ```
/// ```compile_fail
/// use mod_api::{HostTransaction, ServerHost, TransactionContext, TransactionError};
/// fn escape(host: &mut dyn ServerHost) {
///     let _: Result<&TransactionContext, TransactionError<()>> = host.transaction(|_, tx| Ok(tx));
/// }
/// ```
/// ```compile_fail
/// use mod_api::{HostTransaction, ServerHost, TransactionError};
/// fn close(host: &mut dyn ServerHost) {
///     let _: Result<(), TransactionError<()>> = host.transaction(|host, tx| {
///         host.transaction_close(tx, true);
///         Ok(())
///     });
/// }
/// ```
pub trait HostTransaction: ServerHost {
    /// Borrows the current transaction without opening or closing a scope. Returns `None`
    /// without calling `f` when no transaction is open. Writes settle with the existing frame,
    /// even if `f` unwinds and the enclosing action catches it.
    ///
    /// ```compile_fail
    /// use mod_api::{HostTransaction, ServerHost, TransactionContext};
    /// fn escape(host: &mut dyn ServerHost) {
    ///     let _: Option<&TransactionContext> = host.current_transaction(|_, tx| tx);
    /// }
    /// ```
    /// ```compile_fail
    /// use mod_api::{HostTransaction, ServerHost};
    /// fn close(host: &mut dyn ServerHost) {
    ///     host.current_transaction(|host, tx| host.transaction_close(tx, true));
    /// }
    /// ```
    fn current_transaction<T>(
        &mut self,
        f: impl for<'loan> FnOnce(&'loan mut dyn ServerHost, &'loan TransactionContext) -> T,
    ) -> Option<T> {
        let mut f = Some(f);
        let mut value = None;
        self.with_current_transaction_scope(&mut |host, tx| {
            if let Some(f) = f.take() {
                value = Some(f(host, tx));
            }
        })
        .ok()?;
        value
    }

    /// Runs `f` in a transaction, nested in the open one if any (`Transaction.openRoot` and
    /// `open`). `Ok` commits into the transaction around it or, at the outermost, for good,
    /// with the world told of each change once. `Err` aborts, restoring every storage it wrote.
    /// An unwind out of `f` aborts this transaction before reaching the caller; the transaction
    /// around it stays open.
    ///
    /// An error returned by `f` becomes [`TransactionError::Aborted`]. If a transaction cannot
    /// be opened, [`TransactionError::Unavailable`] means `f` did not run.
    /// [`TransactionError::CommitRefused`] means `f` returned `Ok` but its writes were rolled back.
    ///
    /// `f` gets a loan of `&mut dyn ServerHost`, even on a concrete receiver, and a
    /// [`TransactionContext`] to write in. Only the
    /// host's owning scope ends the transaction.
    ///
    /// Covered: block entities (item slots, saved compound, custom name and attachments), cauldrons,
    /// players' inventories, cursors, ender chests and persistent data, entities' inventories
    /// ([`ItemPlace::EntitySlot`](crate::ItemPlace::EntitySlot)), item entities' stacks, and
    /// mod-owned stores enlisted via [`SnapshotJournal`] (arbitrary unenlisted mod memory still
    /// does not roll back).
    /// Aborting restores a player's recorded storage even if the player dies, is in another
    /// level, or is no longer the acting player when the transaction closes.
    fn transaction<T, E>(
        &mut self,
        f: impl for<'loan> FnOnce(&'loan mut dyn ServerHost, &'loan TransactionContext) -> Result<T, E>,
    ) -> Result<T, TransactionError<E>> {
        let mut f = Some(f);
        let mut result = None;
        let settled = self.with_transaction_scope(&mut |host, tx| {
            let Some(f) = f.take() else { return false };
            let outcome = f(host, tx);
            let commit = outcome.is_ok();
            result = Some(outcome);
            commit
        });
        finish_scope(settled, result)
    }

    /// Runs `f` in a transaction with a lent single-slot scratch [`ItemPlace`] initialised from
    /// `stack` (`ItemAccess.forStack`), nested in the open transaction if any. Writes through the
    /// lent place never change its item, only its count and components, refusing what doesn't fit
    /// or is another item.
    ///
    /// On `Ok`, the transaction commits into its enclosing transaction (or for good at the root)
    /// and returns `(value, final_stack)`. On `Err` or unwind, the transaction aborts and the
    /// scratch slot is dropped without publishing. If no transaction can open or `stack` fails
    /// write validation, `f` does not run.
    fn scratch_stack<T, E>(
        &mut self,
        stack: ItemStack,
        f: impl for<'loan> FnOnce(
            &'loan mut dyn ServerHost,
            &'loan TransactionContext,
            &'loan ItemPlace,
        ) -> Result<T, E>,
    ) -> Result<(T, Option<ItemStack>), ScratchError<E>> {
        let mut f = Some(f);
        let mut outcome = None;
        let slots = self
            .with_scratch_stack_scope(stack, &mut |host, tx, place| {
                let Some(f) = f.take() else { return false };
                let result = f(host, tx, place);
                let commit = result.is_ok();
                outcome = Some(result);
                commit
            })
            .map_err(|error| match error {
                ScratchScopeError::Transaction(TransactionScopeError::Unavailable) => {
                    ScratchError::Unavailable
                }
                ScratchScopeError::Transaction(TransactionScopeError::CommitRefused) => {
                    ScratchError::CommitRefused
                }
                ScratchScopeError::Stack(error) => ScratchError::Stack(error),
            })?;
        match (slots, outcome) {
            (Some(slots), Some(Ok(value))) => Ok((value, slots)),
            (_, Some(Err(error))) => Err(ScratchError::Aborted(error)),
            (None, Some(Ok(_))) => Err(ScratchError::CommitRefused),
            (_, None) => Err(ScratchError::Unavailable),
        }
    }

    /// Runs `f` in a transaction with a lent two-slot scratch [`ItemPlace`] whose first slot is
    /// initialised from `stack` (`DispenseFluidContainer`), nested in the open transaction if any.
    /// Reads and extracts use the first slot; inserts fill the first slot when it is empty or
    /// holds the same item and components, and what doesn't fit goes to the second slot.
    ///
    /// On `Ok`, the transaction commits into its enclosing transaction (or for good at the root)
    /// and returns `(value, (first, second))`. On `Err` or unwind, the transaction aborts and the
    /// scratch slots are dropped without publishing. If no transaction can open or `stack` fails
    /// write validation, `f` does not run.
    fn scratch_slots<T, E>(
        &mut self,
        stack: ItemStack,
        f: impl for<'loan> FnOnce(
            &'loan mut dyn ServerHost,
            &'loan TransactionContext,
            &'loan ItemPlace,
        ) -> Result<T, E>,
    ) -> Result<(T, (Option<ItemStack>, Option<ItemStack>)), ScratchError<E>> {
        let mut f = Some(f);
        let mut outcome = None;
        let slots = self
            .with_scratch_slots_scope(stack, &mut |host, tx, place| {
                let Some(f) = f.take() else { return false };
                let result = f(host, tx, place);
                let commit = result.is_ok();
                outcome = Some(result);
                commit
            })
            .map_err(|error| match error {
                ScratchScopeError::Transaction(TransactionScopeError::Unavailable) => {
                    ScratchError::Unavailable
                }
                ScratchScopeError::Transaction(TransactionScopeError::CommitRefused) => {
                    ScratchError::CommitRefused
                }
                ScratchScopeError::Stack(error) => ScratchError::Stack(error),
            })?;
        match (slots, outcome) {
            (Some(slots), Some(Ok(value))) => Ok((value, slots)),
            (_, Some(Err(error))) => Err(ScratchError::Aborted(error)),
            (None, Some(Ok(_))) => Err(ScratchError::CommitRefused),
            (_, None) => Err(ScratchError::Unavailable),
        }
    }
}

impl<H: ServerHost + ?Sized> HostTransaction for H {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeHost;
    use crate::{
        Host, ITEMS, Identifier, ItemResource, ItemStack, ResourceHandler,
        prelude::{BlockEntitiesHost, ItemsHost},
    };

    const AT: [i32; 3] = [0, 64, 0];

    fn fake_with_stone() -> (FakeHost, ItemResource) {
        let mut fake = FakeHost::new();
        let stone = Identifier::parse("minecraft:stone").unwrap();
        fake.registries.resolve_items([stone.clone()]).unwrap();
        let stone = ItemStack::new(fake.item_key(&stone).unwrap(), 1).unwrap();
        let resource = ItemResource::of(&stone);
        fake.level
            .block_entity(AT)
            .with_items(1)
            .items
            .as_mut()
            .unwrap()
            .slots[0] = Some(stone);
        (fake, resource)
    }

    #[test]
    fn borrowing_the_current_transaction_leaves_settlement_to_its_opener() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let (mut fake, resource) = fake_with_stone();
        let level = fake.level.level();
        let items = level.capability(&mut fake, &ITEMS, AT, None).unwrap();
        assert_eq!(
            fake.current_transaction::<()>(|_, _| panic!("no frame")),
            None
        );
        for commit in [false, true] {
            let result = fake.transaction(|host, outer| {
                let panicked = catch_unwind(AssertUnwindSafe(|| {
                    host.current_transaction::<()>(|_, _| panic!("borrow unwound"));
                }));
                assert!(panicked.is_err());
                assert!(host.transaction_matches(Some(outer)));
                let moved = host.current_transaction(|host, joined| {
                    assert_eq!(joined.depth(), outer.depth());
                    assert!(host.transaction_matches(Some(joined)));
                    assert!(host.transaction_matches(Some(outer)));
                    items.extract_at(host, joined, 0, &resource, 1)
                });
                assert_eq!(moved, Some(Ok(1)));
                assert!(host.transaction_matches(Some(outer)));
                assert_eq!(items.amount(host, 0), 0);
                commit.then_some(()).ok_or(())
            });
            assert_eq!(
                result,
                if commit {
                    Ok(())
                } else {
                    Err(TransactionError::Aborted(()))
                }
            );
            assert!(fake.transaction_matches(None));
            assert_eq!(items.amount(&mut fake, 0), if commit { 0 } else { 1 });
        }
    }

    struct NoTx;
    impl Host for NoTx {}
    crate::impl_host_areas!(NoTx);
    impl ServerHost for NoTx {
        fn backend_mut(&mut self) -> Option<crate::BackendMutRef<'_>> {
            panic!("an invalid context must be refused before backend lookup");
        }
    }
    crate::impl_server_host_areas!(NoTx);

    #[test]
    fn generated_writes_refuse_a_foreign_context_before_backend_lookup() {
        let (mut owner, _) = fake_with_stone();
        let level = owner.level.level();
        let block = owner.block_entity(level, AT).unwrap();
        let water = crate::FluidKey(1);
        owner
            .transaction(|_, tx| {
                assert_eq!(
                    level.pickup_fluid(&mut NoTx, AT, None, tx),
                    Err(TransactionError::InvalidContext)
                );
                assert_eq!(
                    level.place_fluid(&mut NoTx, AT, water, None, false, tx),
                    Err(TransactionError::InvalidContext)
                );
                assert_eq!(
                    level.play_fluid_effects(&mut NoTx, AT, water, false, None, tx),
                    Err(TransactionError::InvalidContext)
                );
                assert_eq!(
                    block.set_item_slot(&mut NoTx, tx, 0, None),
                    Err(crate::BlockEntityItemError::InvalidContext)
                );
                Ok::<_, ()>(())
            })
            .unwrap();
    }

    #[test]
    fn a_host_without_transactions_returns_unavailable_without_calling_closure() {
        let mut host = NoTx;
        assert!(host.transaction_matches(None));
        let outcome = host.transaction(|_, _| -> Result<(), ()> {
            panic!("closure must not run when transactions are unavailable");
        });
        assert_eq!(outcome, Err(TransactionError::Unavailable));
        let (_, resource) = fake_with_stone();
        let stack = resource.to_stack(1).unwrap();
        let stack_outcome = host.scratch_stack(stack.clone(), |_, _, _| -> Result<(), ()> {
            panic!("closure must not run when transactions are unavailable");
        });
        assert_eq!(stack_outcome, Err(ScratchError::Unavailable));
        let slots_outcome = host.scratch_slots(stack, |_, _, _| -> Result<(), ()> {
            panic!("closure must not run when transactions are unavailable");
        });
        assert_eq!(slots_outcome, Err(ScratchError::Unavailable));
    }

    #[test]
    fn a_live_context_from_another_host_is_refused_and_leaves_state_unchanged() {
        use crate::{
            ComponentId, EnergyHandler, ItemComponentEnergy, ItemComponentHandler, ItemPlace,
            STORAGE, StorageError,
        };
        let (mut owner, resource) = fake_with_stone();
        let mut other = owner.clone();
        let level = owner.level.level();
        let items = level.capability(&mut owner, &ITEMS, AT, None).unwrap();
        let storage = level.capability(&mut owner, &STORAGE, AT, None).unwrap();
        let place = ItemPlace::BlockEntity {
            level,
            pos: AT,
            side: None,
            slot: 0,
        };
        let component = ComponentId::new("test:charge").unwrap();
        let component_handler = ItemComponentHandler::new(place.clone(), component.clone());
        let energy = ItemComponentEnergy::new(place.clone(), component, 100, 100, 100);

        other
            .transaction(|other, foreign| {
                owner
                    .transaction(|host, own| {
                        assert_eq!((foreign.depth(), own.depth()), (0, 0));
                        assert!(!host.transaction_matches(Some(foreign)));
                        assert!(host.transaction_matches(Some(own)));
                        assert_eq!(
                            items.extract_at(host, foreign, 0, &resource, 1),
                            Err(TransactionError::InvalidContext)
                        );
                        assert_eq!(
                            items.insert_at(host, foreign, 0, &resource, 1),
                            Err(TransactionError::InvalidContext)
                        );
                        assert_eq!(
                            items.set_max_stack_size(host, foreign, 32),
                            Err(TransactionError::InvalidContext)
                        );
                        assert_eq!(
                            items.extract(host, foreign, &resource, 1),
                            Err(TransactionError::InvalidContext)
                        );
                        assert_eq!(
                            storage.insert(host, foreign, &resource, 1),
                            Err(StorageError::InvalidContext)
                        );
                        assert_eq!(
                            storage.extract(host, foreign, &resource, 1),
                            Err(StorageError::InvalidContext)
                        );
                        assert_eq!(
                            place.insert(host, foreign, &resource, 1),
                            Err(TransactionError::InvalidContext)
                        );
                        assert_eq!(
                            place.extract(host, foreign, &resource, 1),
                            Err(TransactionError::InvalidContext)
                        );
                        assert_eq!(
                            place.exchange(host, foreign, &resource, 1),
                            Err(TransactionError::InvalidContext)
                        );
                        assert_eq!(
                            component_handler.write(host, foreign, None),
                            Err(TransactionError::InvalidContext)
                        );
                        assert_eq!(
                            energy.insert(host, foreign, 10),
                            Err(TransactionError::InvalidContext)
                        );
                        assert_eq!(
                            energy.extract(host, foreign, 10),
                            Err(TransactionError::InvalidContext)
                        );
                        assert_eq!(items.amount(host, 0), 1);
                        assert_eq!(items.extract_at(host, own, 0, &resource, 1), Ok(1));
                        Ok::<_, ()>(())
                    })
                    .unwrap();
                assert!(other.transaction_matches(Some(foreign)));
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(items.amount(&mut owner, 0), 0);
        assert_eq!(items.amount(&mut other, 0), 1);
        assert_eq!(owner.journal.closed(), [(1, true)]);
        assert_eq!(other.journal.closed(), [(1, true)]);
    }

    #[test]
    fn an_ancestor_or_closed_context_is_refused_in_a_new_scope() {
        let (mut fake, resource) = fake_with_stone();
        let level = fake.level.level();
        let items = level.capability(&mut fake, &ITEMS, AT, None).unwrap();

        let closed = fake
            .transaction(|host, outer| {
                host.transaction(|host, inner| {
                    assert_eq!((outer.depth(), inner.depth()), (0, 1));
                    assert_eq!(
                        items.extract(host, outer, &resource, 1),
                        Err(TransactionError::InvalidContext)
                    );
                    Ok::<_, ()>(())
                })
                .unwrap();
                Ok::<_, ()>(outer.frame)
            })
            .unwrap();
        closed.lend(|stale| {
            assert_eq!(
                items.extract(&mut fake, stale, &resource, 1),
                Err(TransactionError::InvalidContext)
            );
            fake.transaction(|host, own| {
                assert_eq!(own.depth(), stale.depth());
                assert_eq!(
                    items.extract(host, stale, &resource, 1),
                    Err(TransactionError::InvalidContext)
                );
                assert_eq!(items.amount(host, 0), 1);
                Ok::<_, ()>(())
            })
            .unwrap();
        });
    }

    #[test]
    fn a_transaction_commits_on_ok_and_aborts_on_err_and_nests() {
        let mut fake = FakeHost::new();
        let host: &mut dyn ServerHost = &mut fake;
        let outer = host.transaction(|host, _| {
            let inner = host.transaction(|_, _| Err::<(), _>("refused"));
            assert_eq!(inner, Err(TransactionError::Aborted("refused")));
            let committed = host.transaction(|_, _| Ok::<_, ()>(7)).unwrap();
            Ok::<_, ()>(committed)
        });
        assert_eq!(outer, Ok(7));
        assert_eq!(fake.journal.closed(), [(2, false), (2, true), (1, true)]);
        assert_eq!(fake.journal.depth(), 0);
    }

    #[test]
    fn a_panic_aborts_exactly_the_transaction_it_leaves() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let mut fake = FakeHost::new();
        let host: &mut dyn ServerHost = &mut fake;
        // A child's panic caught inside the root: the child aborts, the root still commits.
        let root = host.transaction(|host, _| {
            let child = catch_unwind(AssertUnwindSafe(|| {
                host.transaction(|_, _| -> Result<(), ()> { panic!("a broken handler") })
            }));
            assert!(child.is_err());
            Ok::<_, ()>(())
        });
        assert_eq!(root, Ok(()));
        // A root's panic caught outside it: the root aborts before the catch sees anything.
        let host: &mut dyn ServerHost = &mut fake;
        let caught = catch_unwind(AssertUnwindSafe(|| {
            host.transaction(|_, _| -> Result<(), ()> { panic!("a broken handler") })
        }));
        assert!(caught.is_err());
        assert_eq!(fake.journal.closed(), [(2, false), (1, true), (1, false)]);
        assert_eq!(fake.journal.depth(), 0);
    }

    struct CounterStore {
        value: std::sync::Mutex<i32>,
        snapshots_taken: std::sync::atomic::AtomicUsize,
        committed: std::sync::Mutex<Vec<(i32, i32)>>,
        panic_on_revert: std::sync::atomic::AtomicBool,
        panic_on_commit: std::sync::atomic::AtomicBool,
    }

    impl CounterStore {
        fn new(initial: i32) -> Arc<Self> {
            Arc::new(Self {
                value: std::sync::Mutex::new(initial),
                snapshots_taken: std::sync::atomic::AtomicUsize::new(0),
                committed: std::sync::Mutex::new(Vec::new()),
                panic_on_revert: std::sync::atomic::AtomicBool::new(false),
                panic_on_commit: std::sync::atomic::AtomicBool::new(false),
            })
        }

        fn get(&self) -> i32 {
            *self.value.lock().unwrap()
        }

        fn set(
            self: &Arc<Self>,
            host: &mut dyn ServerHost,
            tx: &TransactionContext,
            next: i32,
        ) -> Result<(), InvalidTransactionContext> {
            self.update_snapshots(host, tx)?;
            *self.value.lock().unwrap() = next;
            Ok(())
        }
    }

    impl SnapshotJournal for CounterStore {
        type Snapshot = i32;

        fn create_snapshot(&self) -> i32 {
            self.snapshots_taken
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            *self.value.lock().unwrap()
        }

        fn revert_to_snapshot(&self, snapshot: i32) {
            if self
                .panic_on_revert
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                panic!("participant restore failed");
            }
            *self.value.lock().unwrap() = snapshot;
        }

        fn on_root_commit(&self, original: i32, _host: &mut dyn ServerHost) {
            if self
                .panic_on_commit
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                panic!("participant root commit failed");
            }
            let current = *self.value.lock().unwrap();
            self.committed.lock().unwrap().push((original, current));
        }
    }

    #[test]
    fn simulated_or_aborted_belt_transfer_restores_both_ends() {
        use crate::{Overanswered, resource_util::move_resources};
        use std::sync::Mutex;

        struct BeltStore {
            slot: Mutex<Option<(ItemResource, u32)>>,
            commits: Mutex<Vec<Option<(ItemResource, u32)>>>,
        }

        impl SnapshotJournal for BeltStore {
            type Snapshot = Option<(ItemResource, u32)>;

            fn create_snapshot(&self) -> Self::Snapshot {
                self.slot.lock().unwrap().clone()
            }

            fn revert_to_snapshot(&self, snapshot: Self::Snapshot) {
                *self.slot.lock().unwrap() = snapshot;
            }

            fn on_root_commit(&self, original: Self::Snapshot, _host: &mut dyn ServerHost) {
                self.commits.lock().unwrap().push(original);
            }
        }

        struct BeltHandler(Arc<BeltStore>);

        impl ResourceHandler<ItemResource> for BeltHandler {
            fn size(&self, _host: &mut dyn ServerHost) -> usize {
                1
            }

            fn resource(&self, _host: &mut dyn ServerHost, index: usize) -> Option<ItemResource> {
                (index == 0)
                    .then(|| self.0.slot.lock().unwrap().as_ref().map(|(r, _)| r.clone()))
                    .flatten()
            }

            fn amount(&self, _host: &mut dyn ServerHost, index: usize) -> u32 {
                if index != 0 {
                    return 0;
                }
                self.0.slot.lock().unwrap().as_ref().map_or(0, |(_, n)| *n)
            }

            fn capacity(
                &self,
                _host: &mut dyn ServerHost,
                index: usize,
                _resource: Option<&ItemResource>,
            ) -> u32 {
                if index == 0 { 64 } else { 0 }
            }

            fn insert_at(
                &self,
                host: &mut dyn ServerHost,
                tx: &TransactionContext,
                index: usize,
                resource: &ItemResource,
                amount: u32,
            ) -> Result<u32, TransactionError<Overanswered>> {
                if index != 0 || amount == 0 {
                    if !host.transaction_matches(Some(tx)) {
                        return Err(TransactionError::InvalidContext);
                    }
                    return Ok(0);
                }
                self.0.update_snapshots(host, tx)?;
                let mut guard = self.0.slot.lock().unwrap();
                match &mut *guard {
                    None => {
                        let accepted = amount.min(64);
                        *guard = Some((resource.clone(), accepted));
                        Ok(accepted)
                    }
                    Some((held, count)) if held == resource => {
                        let accepted = amount.min(64 - *count);
                        *count += accepted;
                        Ok(accepted)
                    }
                    Some(_) => Ok(0),
                }
            }

            fn extract_at(
                &self,
                host: &mut dyn ServerHost,
                tx: &TransactionContext,
                index: usize,
                resource: &ItemResource,
                amount: u32,
            ) -> Result<u32, TransactionError<Overanswered>> {
                if index != 0 || amount == 0 {
                    if !host.transaction_matches(Some(tx)) {
                        return Err(TransactionError::InvalidContext);
                    }
                    return Ok(0);
                }
                self.0.update_snapshots(host, tx)?;
                let mut guard = self.0.slot.lock().unwrap();
                match &mut *guard {
                    Some((held, count)) if held == resource => {
                        let taken = amount.min(*count);
                        *count -= taken;
                        if *count == 0 {
                            *guard = None;
                        }
                        Ok(taken)
                    }
                    _ => Ok(0),
                }
            }
        }

        let (mut fake, stone) = fake_with_stone();
        // Put 5 stone in the vanilla chest at AT.
        let five = stone.to_stack(5).unwrap();
        fake.level
            .block_entity(AT)
            .with_items(1)
            .items
            .as_mut()
            .unwrap()
            .slots[0] = Some(five);
        let level = fake.level.level();
        let chest = level.capability(&mut fake, &ITEMS, AT, None).unwrap();
        let belt_store = Arc::new(BeltStore {
            slot: Mutex::new(Some((stone.clone(), 2))),
            commits: Mutex::new(Vec::new()),
        });
        let belt = BeltHandler(Arc::clone(&belt_store));
        let belt_ref: &dyn ResourceHandler<ItemResource> = &belt;

        // Simulate / abort a transfer from the vanilla chest onto the belt: both ends restore.
        let simulated: Result<u32, TransactionError<u32>> = fake.transaction(|host, tx| {
            let moved = move_resources(
                host,
                &chest,
                belt_ref,
                |_, _: &ItemResource| true,
                3,
                Some(tx),
            )
            .unwrap();
            assert_eq!(moved, 3);
            assert_eq!(chest.amount(host, 0), 2);
            assert_eq!(belt.amount(host, 0), 5);
            Err(moved)
        });
        assert_eq!(simulated, Err(TransactionError::Aborted(3)));
        assert_eq!(chest.amount(&mut fake, 0), 5);
        assert_eq!(belt.amount(&mut fake, 0), 2);
        assert!(belt_store.commits.lock().unwrap().is_empty());

        // Commit the transfer: both ends keep their new counts and on_root_commit sees original=2.
        let committed = fake
            .transaction(|host, tx| {
                let moved = move_resources(
                    host,
                    &chest,
                    belt_ref,
                    |_, _: &ItemResource| true,
                    3,
                    Some(tx),
                )
                .unwrap();
                Ok::<_, ()>(moved)
            })
            .unwrap();
        assert_eq!(committed, 3);
        assert_eq!(chest.amount(&mut fake, 0), 2);
        assert_eq!(belt.amount(&mut fake, 0), 5);
        assert_eq!(*belt_store.commits.lock().unwrap(), vec![Some((stone, 2))]);
    }

    #[test]
    fn repeated_writes_at_one_depth_snapshot_once_and_restore_initial_state() {
        let mut fake = FakeHost::new();
        let store = CounterStore::new(10);

        let aborted = fake.transaction(|host, tx| {
            store.set(host, tx, 20).unwrap();
            store.set(host, tx, 30).unwrap();
            store.set(host, tx, 40).unwrap();
            assert_eq!(store.get(), 40);
            Err::<(), _>("abort")
        });
        assert_eq!(aborted, Err(TransactionError::Aborted("abort")));
        assert_eq!(store.get(), 10);
        assert_eq!(
            store
                .snapshots_taken
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert!(store.committed.lock().unwrap().is_empty());
    }

    #[test]
    fn child_commit_followed_by_parent_abort_restores_outer_and_promoted_snapshots() {
        let mut fake = FakeHost::new();
        let outer_and_child = CounterStore::new(1);
        let child_only = CounterStore::new(100);
        let child_aborted = CounterStore::new(500);

        let result = fake.transaction(|host, outer| {
            outer_and_child.set(host, outer, 2).unwrap();

            // Child 1 aborts: its write restores immediately, outer stays at 2.
            let c1 = host.transaction(|host, inner| {
                child_aborted.set(host, inner, 501).unwrap();
                outer_and_child.set(host, inner, 99).unwrap();
                Err::<(), _>("child abort")
            });
            assert_eq!(c1, Err(TransactionError::Aborted("child abort")));
            assert_eq!(child_aborted.get(), 500);
            assert_eq!(outer_and_child.get(), 2);

            // Child 2 commits: outer_and_child keeps outer's older snapshot (1), while
            // child_only promotes its snapshot (100) into the parent.
            host.transaction(|host, inner| {
                outer_and_child.set(host, inner, 3).unwrap();
                child_only.set(host, inner, 200).unwrap();
                Ok::<_, ()>(())
            })
            .unwrap();
            assert_eq!(outer_and_child.get(), 3);
            assert_eq!(child_only.get(), 200);
            // Neither has received on_root_commit yet.
            assert!(outer_and_child.committed.lock().unwrap().is_empty());
            assert!(child_only.committed.lock().unwrap().is_empty());

            // Parent aborts: both outer_and_child and promoted child_only restore.
            Err::<(), _>("parent abort")
        });
        assert_eq!(result, Err(TransactionError::Aborted("parent abort")));
        assert_eq!(outer_and_child.get(), 1);
        assert_eq!(child_only.get(), 100);
        assert_eq!(child_aborted.get(), 500);
        assert!(outer_and_child.committed.lock().unwrap().is_empty());
        assert!(child_only.committed.lock().unwrap().is_empty());
    }

    #[test]
    fn unwinding_and_failing_participants_settle_remaining_journals_and_never_report_success() {
        let (mut fake, resource) = fake_with_stone();
        let level = fake.level.level();
        let items = level.capability(&mut fake, &ITEMS, AT, None).unwrap();

        // 1. Panic inside closure aborts and restores enlisted store.
        let store = CounterStore::new(7);
        let unwound = catch_unwind(AssertUnwindSafe(|| {
            let _ = fake.transaction(|host, tx| -> Result<(), ()> {
                store.set(host, tx, 99).unwrap();
                panic!("boom in closure");
            });
        }));
        assert!(unwound.is_err());
        assert_eq!(store.get(), 7);
        assert!(store.committed.lock().unwrap().is_empty());

        // 2. A panicking revert_to_snapshot does not stop remaining journals or vanilla storage
        //    from restoring, and is never reported as a clean success/abort.
        let failing = CounterStore::new(10);
        failing
            .panic_on_revert
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let surviving = CounterStore::new(20);
        let failed_restore = catch_unwind(AssertUnwindSafe(|| {
            fake.transaction(|host, tx| {
                assert_eq!(items.extract_at(host, tx, 0, &resource, 1), Ok(1));
                failing.set(host, tx, 11).unwrap();
                surviving.set(host, tx, 22).unwrap();
                Err::<(), _>("abort")
            })
        }));
        assert!(failed_restore.is_err());
        assert_eq!(surviving.get(), 20);
        assert_eq!(items.amount(&mut fake, 0), 1);

        // 3. A panicking on_root_commit does not stop remaining queued journals from running,
        //    and leaves the coordinator ready for later transactions.
        let bad_commit = CounterStore::new(1);
        bad_commit
            .panic_on_commit
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let good_commit = CounterStore::new(2);
        let failed_commit = catch_unwind(AssertUnwindSafe(|| {
            fake.transaction(|host, tx| {
                bad_commit.set(host, tx, 10).unwrap();
                good_commit.set(host, tx, 20).unwrap();
                Ok::<_, ()>(())
            })
        }));
        assert!(failed_commit.is_err());
        assert_eq!(*good_commit.committed.lock().unwrap(), vec![(2, 20)]);

        // Coordinator is not stuck in processing mode after the panic.
        let later = CounterStore::new(3);
        fake.transaction(|host, tx| {
            later.set(host, tx, 30).unwrap();
            Ok::<_, ()>(())
        })
        .unwrap();
        assert_eq!(*later.committed.lock().unwrap(), vec![(3, 30)]);
    }

    #[test]
    fn root_commit_notification_starts_fresh_root_transaction_with_neoforge_queue_semantics() {
        use std::sync::Mutex;

        let mut fake = FakeHost::new();
        let events = Arc::new(Mutex::new(Vec::<String>::new()));

        let journal_b = CounterStore::new(10);
        let root_cb_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let root_cb = {
            let hits = Arc::clone(&root_cb_hits);
            let events = Arc::clone(&events);
            RootCommitJournal::new(move |host| {
                assert!(host.transaction_matches(None));
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                events.lock().unwrap().push("root_cb".into());
            })
        };

        // Aborted RootCommitJournal never fires.
        let _ = fake.transaction(|host, tx| {
            root_cb.update_snapshots(host, tx).unwrap();
            Err::<(), _>("abort")
        });
        assert_eq!(root_cb_hits.load(std::sync::atomic::Ordering::SeqCst), 0);

        struct ReentrantA {
            value: Mutex<i32>,
            b: Arc<CounterStore>,
            root_cb: Arc<RootCommitJournal<Box<dyn Fn(&mut dyn ServerHost) + Send + Sync>>>,
            events: Arc<Mutex<Vec<String>>>,
        }

        impl SnapshotJournal for ReentrantA {
            type Snapshot = i32;

            fn create_snapshot(&self) -> i32 {
                *self.value.lock().unwrap()
            }

            fn revert_to_snapshot(&self, snapshot: i32) {
                *self.value.lock().unwrap() = snapshot;
            }

            fn on_root_commit(&self, original: i32, host: &mut dyn ServerHost) {
                // Frame is closed: we may open a fresh root transaction.
                assert!(host.transaction_matches(None));
                let now = *self.value.lock().unwrap();
                self.events
                    .lock()
                    .unwrap()
                    .push(format!("A({original}->{now})"));
                if original == 0 {
                    // Open a fresh root transaction that touches:
                    // - B (already queued from T1 -> keeps its earliest original state 10!)
                    // - root_cb (newly enlisted -> runs after B)
                    host.transaction(|host, tx| {
                        assert_eq!(tx.depth(), 0);
                        self.b.set(host, tx, 30).unwrap();
                        self.root_cb.update_snapshots(host, tx).unwrap();
                        Ok::<_, ()>(())
                    })
                    .unwrap();
                }
            }
        }

        let boxed_cb: Arc<RootCommitJournal<Box<dyn Fn(&mut dyn ServerHost) + Send + Sync>>> = {
            let hits = Arc::clone(&root_cb_hits);
            let events = Arc::clone(&events);
            RootCommitJournal::new(Box::new(move |host: &mut dyn ServerHost| {
                assert!(host.transaction_matches(None));
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                events.lock().unwrap().push("root_cb".into());
            }))
        };
        let journal_a = Arc::new(ReentrantA {
            value: Mutex::new(0),
            b: Arc::clone(&journal_b),
            root_cb: Arc::clone(&boxed_cb),
            events: Arc::clone(&events),
        });

        // Also verify a journal re-enlisted from its own on_root_commit is notified a second time
        // with the second transaction's original state.
        let self_reentrant_calls = Arc::new(Mutex::new(Vec::<(i32, i32)>::new()));
        struct SelfReentrant {
            value: Mutex<i32>,
            self_ref: Mutex<Option<Arc<SelfReentrant>>>,
            calls: Arc<Mutex<Vec<(i32, i32)>>>,
        }
        impl SnapshotJournal for SelfReentrant {
            type Snapshot = i32;
            fn create_snapshot(&self) -> i32 {
                *self.value.lock().unwrap()
            }
            fn revert_to_snapshot(&self, snapshot: i32) {
                *self.value.lock().unwrap() = snapshot;
            }
            fn on_root_commit(&self, original: i32, host: &mut dyn ServerHost) {
                let now = *self.value.lock().unwrap();
                self.calls.lock().unwrap().push((original, now));
                if original == 1 {
                    let me = self.self_ref.lock().unwrap().clone().unwrap();
                    host.transaction(|host, tx| {
                        me.update_snapshots(host, tx).unwrap();
                        *me.value.lock().unwrap() = 3;
                        Ok::<_, ()>(())
                    })
                    .unwrap();
                }
            }
        }
        let self_j = Arc::new(SelfReentrant {
            value: Mutex::new(1),
            self_ref: Mutex::new(None),
            calls: Arc::clone(&self_reentrant_calls),
        });
        *self_j.self_ref.lock().unwrap() = Some(Arc::clone(&self_j));

        fake.transaction(|host, tx| {
            journal_a.update_snapshots(host, tx).unwrap();
            *journal_a.value.lock().unwrap() = 1;
            journal_b.set(host, tx, 20).unwrap();
            self_j.update_snapshots(host, tx).unwrap();
            *self_j.value.lock().unwrap() = 2;
            Ok::<_, ()>(())
        })
        .unwrap();

        // Break the test cycle so SelfReentrant drops cleanly.
        *self_j.self_ref.lock().unwrap() = None;

        // B kept its earliest original state (10), not T2's (20), and was notified once with final 30.
        assert_eq!(*journal_b.committed.lock().unwrap(), vec![(10, 30)]);
        assert_eq!(*events.lock().unwrap(), vec!["A(0->1)", "root_cb"]);
        assert_eq!(root_cb_hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        // SelfReentrant was dequeued before running, so its re-entrant T2 queued it again with original=2.
        assert_eq!(*self_reentrant_calls.lock().unwrap(), vec![(1, 2), (2, 3)]);
    }

    #[test]
    fn enlist_refuses_foreign_ancestor_and_closed_contexts_without_snapshotting() {
        let mut owner = FakeHost::new();
        let mut other = FakeHost::new();
        let store = CounterStore::new(5);

        let stale_frame = owner
            .transaction(|host, outer| {
                // Ancestor context refused inside nested frame.
                host.transaction(|host, _inner| {
                    assert_eq!(
                        store.update_snapshots(host, outer),
                        Err(InvalidTransactionContext)
                    );
                    Ok::<_, ()>(())
                })
                .unwrap();

                // Foreign host context refused.
                other
                    .transaction(|_, foreign| {
                        assert_eq!(
                            store.update_snapshots(host, foreign),
                            Err(InvalidTransactionContext)
                        );
                        Ok::<_, ()>(())
                    })
                    .unwrap();

                // Host without transactions refuses.
                assert_eq!(
                    store.update_snapshots(&mut NoTx, outer),
                    Err(InvalidTransactionContext)
                );

                Ok::<_, ()>(outer.frame)
            })
            .unwrap();

        // Closed / stale context refused outside and inside a new frame at the same depth.
        stale_frame.lend(|stale| {
            assert_eq!(
                store.update_snapshots(&mut owner, stale),
                Err(InvalidTransactionContext)
            );
            owner
                .transaction(|host, _fresh| {
                    assert_eq!(
                        store.update_snapshots(host, stale),
                        Err(InvalidTransactionContext)
                    );
                    Ok::<_, ()>(())
                })
                .unwrap();
        });

        assert_eq!(
            store
                .snapshots_taken
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }
}
