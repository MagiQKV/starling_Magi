//! The energy capability (arismoko/horizon#41 §7): [`ENERGY`], as NeoForge 26.3's
//! `Capabilities.Energy.BLOCK`, an [`EnergyHandler`]: an amount and a capacity, with no resource,
//! written only inside a transaction.
use crate::content::resource::{Ends, move_once};
use crate::{
    BlockSide, Capability, CapabilityKey, ItemCapabilityKey, Overanswered, ServerHost,
    TransactionContext, TransactionError,
};
use std::marker::PhantomData;

/// A block's energy (NeoForge's `EnergyHandler`): stateless, given the host, and written only in
/// a transaction, as a [`ResourceHandler`](crate::ResourceHandler) is. Pass the context for the
/// innermost open transaction to a write. The capability refuses a mismatched context with
/// `TransactionError::InvalidContext` without calling the provider.
pub trait EnergyHandler: Send + Sync {
    /// How much it holds.
    fn amount(&self, host: &mut dyn ServerHost) -> u32;
    /// How much it holds when full.
    fn capacity(&self, host: &mut dyn ServerHost) -> u32;
    /// Puts up to `amount` in, in transaction `tx`: how much went. Never more than `amount`.
    /// A mismatched `tx` returns `Err(TransactionError::InvalidContext)`.
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        amount: u32,
    ) -> Result<u32, TransactionError<Overanswered>>;
    /// Takes up to `amount` out, in transaction `tx`: how much came. Never more than `amount`.
    /// A mismatched `tx` returns `Err(TransactionError::InvalidContext)`.
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        amount: u32,
    ) -> Result<u32, TransactionError<Overanswered>>;
}

impl Capability<dyn EnergyHandler> {
    fn check_energy_transfer(
        &self,
        answer: Result<u32, TransactionError<Overanswered>>,
        amount: u32,
        operation: &str,
    ) -> Result<u32, TransactionError<Overanswered>> {
        answer
            .and_then(|answer| {
                crate::content::resource::checked_transfer(answer, amount)
                    .map_err(TransactionError::Aborted)
            })
            .map_err(|mut error| {
                match &mut error {
                    TransactionError::InvalidContext
                    | TransactionError::Unavailable
                    | TransactionError::CommitRefused => {
                        let owner = self.owner.unwrap_or("the game");
                        log::warn!("Energy handler from {owner}: {operation}: {error:?}");
                    }
                    TransactionError::Aborted(over) if over.owner.is_none() => {
                        crate::block::item_place::warn_broken(self.owner, &operation);
                        over.owner = Some(self.owner());
                    }
                    TransactionError::Aborted(_) => {}
                }
                error
            })
    }
}

impl EnergyHandler for Capability<dyn EnergyHandler> {
    fn amount(&self, host: &mut dyn ServerHost) -> u32 {
        self.handler.amount(host)
    }
    fn capacity(&self, host: &mut dyn ServerHost) -> u32 {
        self.handler.capacity(host)
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        amount: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        if !host.transaction_matches(Some(tx)) {
            return Err(TransactionError::InvalidContext);
        }
        self.check_energy_transfer(self.handler.insert(host, tx, amount), amount, "insert")
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        amount: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        if !host.transaction_matches(Some(tx)) {
            return Err(TransactionError::InvalidContext);
        }
        self.check_energy_transfer(self.handler.extract(host, tx, amount), amount, "extract")
    }
}

/// Energy, as NeoForge 26.3's `Capabilities.Energy.BLOCK`: a block entity's energy as one side
/// reaches it. The game answers it for a mod block entity's buffer (`Registrar::block_energy`, as
/// `SimpleEnergyHandler`): its capacity, the most one insert and one extract move, and the sides
/// a fill comes through and a drain leaves by.
pub const ENERGY: CapabilityKey<dyn EnergyHandler> = CapabilityKey {
    name: "sunrise:energy",
    default: Some(crate::BlockCapabilityDefault::Server(|host, at| {
        crate::backend_of(host)
            .and_then(|backend| backend.energy_amount(at))
            .map(|_| Box::new(GameEnergy(at)) as Box<dyn EnergyHandler>)
    })),
    handler: PhantomData,
};

/// Project the first [`ENERGY`] answer into a presence result without constructing any handler.
/// `game` is whether the game's own buffer answers at `site`, `None` where the view cannot tell
/// (the declared-buffer table is built only by the server's block entity pass, so a client
/// view cannot resolve the game's buffer). Then the providers ahead of the game's slot are still
/// asked, and the answer is `None` only when the game's slot is reached: no provider after it is
/// asked, as acquisition would not ask one when the game answers.
pub fn energy_capability_present(
    view: &dyn crate::LevelHost,
    site: crate::BlockCapabilitySite,
    game: Option<bool>,
) -> Option<bool> {
    let Some(providers) = crate::BlockProviders::at(&ENERGY, site) else {
        return game;
    };
    match providers.presence(view, game.unwrap_or(true)) {
        crate::Answer::Mod(..) => Some(true),
        crate::Answer::Game => game,
        crate::Answer::Nobody => Some(false),
    }
}

/// Energy held by an item, as NeoForge 26.3's `Capabilities.Energy.ITEM`: a handler for the item at
/// one place, found with [`ItemPlace::capability`](crate::ItemPlace::capability), whose changes
/// rewrite the item there with an [`exchange`](crate::ItemPlace::exchange) of one, so from a stack
/// of more than one the changed item splits off. Vanilla has no energy items, so only mods answer
/// it.
pub const ITEM_ENERGY: ItemCapabilityKey<dyn EnergyHandler> =
    ItemCapabilityKey::new("sunrise:item_energy");

/// The game's own [`ENERGY`]: a mod block entity's buffer, as `.side` reaches it.
struct GameEnergy(BlockSide);
impl EnergyHandler for GameEnergy {
    fn amount(&self, host: &mut dyn ServerHost) -> u32 {
        crate::backend_of(host)
            .and_then(|backend| backend.energy_amount(self.0))
            .unwrap_or(0)
    }
    fn capacity(&self, host: &mut dyn ServerHost) -> u32 {
        crate::backend_of(host).map_or(0, |backend| backend.energy_capacity(self.0))
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        amount: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        if !host.transaction_matches(Some(tx)) {
            return Err(TransactionError::InvalidContext);
        }
        Ok(crate::backend_mut_of(host)
            .map_or(0, |backend| backend.energy_insert(self.0, amount, tx))
            .min(amount))
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        amount: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        if !host.transaction_matches(Some(tx)) {
            return Err(TransactionError::InvalidContext);
        }
        Ok(crate::backend_mut_of(host)
            .map_or(0, |backend| backend.energy_extract(self.0, amount, tx))
            .min(amount))
    }
}

/// Borrowed energy move endpoint: a [`Capability`] (attributed in [`Overanswered`]) or bare `&dyn EnergyHandler` (must journal writes under `tx`).
// no wire: borrows a process-local trait object.
#[non_exhaustive]
pub struct EnergyEndpoint<'a> {
    handler: &'a (dyn EnergyHandler + 'a),
    owner: Option<&'static str>,
}

impl<'a> From<&'a Capability<dyn EnergyHandler>> for EnergyEndpoint<'a> {
    fn from(capability: &'a Capability<dyn EnergyHandler>) -> Self {
        Self {
            handler: capability,
            owner: Some(capability.owner_str()),
        }
    }
}

impl<'a> From<&'a (dyn EnergyHandler + 'a)> for EnergyEndpoint<'a> {
    fn from(handler: &'a (dyn EnergyHandler + 'a)) -> Self {
        Self {
            handler,
            owner: None,
        }
    }
}

/// Moves up to `max` energy from `from` to `to` in `tx` (`EnergyHandlerUtil.move`), retrying partial accepts on rollback and requiring custom endpoints to journal writes under `tx`.
pub fn move_energy<'a>(
    host: &mut dyn ServerHost,
    from: impl Into<EnergyEndpoint<'a>>,
    to: impl Into<EnergyEndpoint<'a>>,
    max: u32,
    tx: &TransactionContext,
) -> Result<u32, TransactionError<Overanswered>> {
    if !host.transaction_matches(Some(tx)) {
        return Err(TransactionError::InvalidContext);
    }
    let (from, to) = (from.into(), to.into());
    let want = max.min(from.handler.amount(host));
    if want == 0 {
        return Ok(0);
    }
    move_once(
        host,
        Ends {
            from: from.owner,
            to: to.owner,
            at: &"energy",
        },
        want,
        |host, tx, want| from.handler.extract(host, tx, want),
        |host, tx, out| to.handler.insert(host, tx, out),
    )
}

/// `EnergyHandlerUtil`'s queries, on any energy handler (a [`Capability`] reaches them through its
/// handler): `cap.is_full(host)`. To pass calls through to another handler
/// (`DelegatingEnergyHandler`), implement [`EnergyHandler`] on a struct holding it and forward.
impl dyn EnergyHandler {
    /// Whether it holds its capacity (`isFull`).
    pub fn is_full(&self, host: &mut dyn ServerHost) -> bool {
        self.amount(host) >= self.capacity(host)
    }
    /// A comparator's signal reading it (`getRedstoneSignalFromEnergyHandler`), vanilla's
    /// container formula: 0 when empty, else `1 + floor(14 * amount / capacity)`, 15 when full.
    pub fn comparator_signal(&self, host: &mut dyn ServerHost) -> u8 {
        let amount = u64::from(self.amount(host));
        let capacity = u64::from(self.capacity(host));
        if amount == 0 || capacity == 0 {
            return 0;
        }
        (1 + 14 * amount.min(capacity) / capacity) as u8
    }
}

/// No energy and no room, refusing both ways (`EmptyEnergyHandler`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// no wire: a mod-side handler, invoked where it was built; never crosses the boundary.
// exhaustive: a unit marker
pub struct EmptyEnergyHandler;
impl EnergyHandler for EmptyEnergyHandler {
    fn amount(&self, _: &mut dyn ServerHost) -> u32 {
        0
    }
    fn capacity(&self, _: &mut dyn ServerHost) -> u32 {
        0
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        _: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        if !host.transaction_matches(Some(tx)) {
            return Err(TransactionError::InvalidContext);
        }
        Ok(0)
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        _: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        if !host.transaction_matches(Some(tx)) {
            return Err(TransactionError::InvalidContext);
        }
        Ok(0)
    }
}

/// An endless source (`InfiniteEnergyHandler`): every extract is given whole, nothing goes in. A
/// creative battery.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// no wire: a mod-side handler, invoked where it was built; never crosses the boundary.
// exhaustive: a unit marker
pub struct InfiniteEnergyHandler;
impl EnergyHandler for InfiniteEnergyHandler {
    fn amount(&self, _: &mut dyn ServerHost) -> u32 {
        u32::MAX
    }
    fn capacity(&self, _: &mut dyn ServerHost) -> u32 {
        u32::MAX
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        _: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        if !host.transaction_matches(Some(tx)) {
            return Err(TransactionError::InvalidContext);
        }
        Ok(0)
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        amount: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        if !host.transaction_matches(Some(tx)) {
            return Err(TransactionError::InvalidContext);
        }
        Ok(amount)
    }
}

/// A sink that destroys what goes in and holds nothing (`VoidingEnergyHandler`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// no wire: a mod-side handler, invoked where it was built; never crosses the boundary.
// exhaustive: a unit marker
pub struct VoidingEnergyHandler;
impl EnergyHandler for VoidingEnergyHandler {
    fn amount(&self, _: &mut dyn ServerHost) -> u32 {
        0
    }
    fn capacity(&self, _: &mut dyn ServerHost) -> u32 {
        u32::MAX
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        amount: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        if !host.transaction_matches(Some(tx)) {
            return Err(TransactionError::InvalidContext);
        }
        Ok(amount)
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        _: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        if !host.transaction_matches(Some(tx)) {
            return Err(TransactionError::InvalidContext);
        }
        Ok(0)
    }
}

/// Another handler with at most `max_insert` going in and `max_extract` coming out per call
/// (`LimitingEnergyHandler`): each call is clamped, then forwarded in the same transaction, as a
/// cable's throughput.
// no wire: a mod-side handler, invoked where it was built; never crosses the boundary.
// exhaustive: its fields are private, so mods cannot build or destructure it
pub struct LimitingEnergyHandler {
    inner: Box<dyn EnergyHandler>,
    max_insert: u32,
    max_extract: u32,
}
impl LimitingEnergyHandler {
    /// `inner`, limited to `max_insert` in and `max_extract` out per call.
    pub fn new(inner: Box<dyn EnergyHandler>, max_insert: u32, max_extract: u32) -> Self {
        Self {
            inner,
            max_insert,
            max_extract,
        }
    }
}
impl EnergyHandler for LimitingEnergyHandler {
    fn amount(&self, host: &mut dyn ServerHost) -> u32 {
        self.inner.amount(host)
    }
    fn capacity(&self, host: &mut dyn ServerHost) -> u32 {
        self.inner.capacity(host)
    }
    fn insert(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        amount: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        if !host.transaction_matches(Some(tx)) {
            return Err(TransactionError::InvalidContext);
        }
        self.inner.insert(host, tx, amount.min(self.max_insert))
    }
    fn extract(
        &self,
        host: &mut dyn ServerHost,
        tx: &TransactionContext,
        amount: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        if !host.transaction_matches(Some(tx)) {
            return Err(TransactionError::InvalidContext);
        }
        self.inner.extract(host, tx, amount.min(self.max_extract))
    }
}

#[cfg(test)]
#[path = "energy_capability_tests.rs"]
mod tests;
