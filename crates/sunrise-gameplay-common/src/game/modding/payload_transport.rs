//! Sole-owner main execution and root-commit raw publication.

use mod_api::{
    __private::game::CallbackFailure, ConfigurationTaskError, HandlerThread, IPayloadContext,
    Identifier, PayloadAccepted, PayloadBundle, PayloadBytes, PayloadContextError,
    PayloadDirection, PayloadId, PayloadProtocol, PayloadSendError, PayloadWork, PayloadWorkStatus,
    PlayerRef, Text, TransactionContext, TransactionScopeError, TransactionUnavailable,
};
use std::sync::Arc;
use sunrise_protocol::payload_negotiation::Phase;
use sunrise_sim::raw_payloads::{
    Body, Endpoint, Incoming, Prepared, Side, ValidatedBundle, connection::Epoch,
};

/// Fits the journal-growth allowance already charged by each prepared operation.
pub struct Deferred {
    epoch: Arc<Epoch>,
    prepared: Prepared,
}
const _: () = assert!(std::mem::size_of::<Deferred>() <= 256);
impl Deferred {
    pub fn publish(self) {
        let _ = self.epoch.with_active(|| self.prepared.publish());
    }
}
pub trait PayloadTransportGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    fn player_send_payload(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        let sender = self
            .side_online_player_sender(lp, player)
            .ok_or(PayloadSendError::StaleEpoch)?;
        self.queue_current_payload(lp, Endpoint::server(sender), id, bytes)
    }
    /// `player_send_payload` to each of `players`; a refused send is skipped. The caller crossed
    /// the body once; each connection's queue owns its own copy.
    fn players_send_payload(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        players: &[PlayerRef],
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> u32 {
        players
            .iter()
            .filter(|player| {
                self.player_send_payload(lp, **player, id, bytes.clone())
                    .is_ok()
            })
            .count() as u32
    }
    fn player_send_bundled_payloads(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
        bundle: &PayloadBundle,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        let validated = ValidatedBundle::validate(bundle)?;
        self.queue_checked_bundle_to_player(lp, player, &validated)
    }
    /// Validate `bundle` once at the engine boundary, then queue it atomically on each of
    /// `players`, skipping any player who fails per-connection checks.
    fn send_bundled_payloads(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        players: &[PlayerRef],
        bundle: &PayloadBundle,
    ) -> Result<u32, PayloadSendError> {
        let validated = ValidatedBundle::validate(bundle)?;
        if players.is_empty() {
            return Ok(0);
        }
        Ok(players
            .iter()
            .filter(|player| {
                self.queue_checked_bundle_to_player(lp, **player, &validated)
                    .is_ok()
            })
            .count() as u32)
    }
    fn queue_checked_bundle_to_player(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        player: PlayerRef,
        bundle: &ValidatedBundle<'_>,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        let sender = self
            .side_online_player_sender(lp, player)
            .ok_or(PayloadSendError::StaleEpoch)?;
        let endpoint = Endpoint::server(sender);
        let epoch = endpoint
            .transport()
            .epoch()
            .ok_or(PayloadSendError::NotNegotiated)?;
        let prepared = endpoint.prepare_bundle(&epoch, bundle)?;
        self.after_commit(
            lp,
            super::transactions::After::Payload(Deferred { epoch, prepared }),
        );
        Ok(PayloadAccepted::Queued)
    }
    fn queue_current_payload(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        endpoint: Endpoint,
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        let epoch = endpoint
            .transport()
            .epoch()
            .ok_or(PayloadSendError::NotNegotiated)?;
        self.queue_payload(lp, endpoint, epoch, id, bytes)
    }
    fn queue_payload(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        endpoint: Endpoint,
        epoch: Arc<Epoch>,
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        let prepared = endpoint.prepare(&epoch, id, bytes)?;
        self.after_commit(
            lp,
            super::transactions::After::Payload(Deferred { epoch, prepared }),
        );
        Ok(PayloadAccepted::Queued)
    }
    /// Use the receiving endpoint, not a sender resolved from a later guest incarnation.
    fn run_payload(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        endpoint: Endpoint,
        mut incoming: Incoming,
    ) {
        if !incoming.epoch.active() {
            return;
        }
        let body = incoming.take_body();
        let (failure, reason) = self.storage_scope(lp, |game, lp, _| {
            let mut context: MainContext<'_, '_, Self> = MainContext {
                at: game.at(lp),
                epoch: &incoming.epoch,
                endpoint: endpoint.clone(),
                receiver: &incoming.receiver,
                disconnect: None,
                failure: None,
                resource_lifetime: std::marker::PhantomData,
            };
            let result = match body {
                Body::Payload(bytes) if incoming.receiver.thread == HandlerThread::Main => {
                    incoming.receiver.handle(bytes, &mut context)
                }
                Body::Payload(_) => Err(CallbackFailure::Refused(
                    "payload was not dispatched on its declared network executor".into(),
                )),
                Body::Work(work) => incoming.receiver.run_work(work, &mut context),
            };
            let failure = match result {
                Err(error @ (CallbackFailure::Panicked | CallbackFailure::Poisoned)) => Some(error),
                result => context.failure.take().or_else(|| result.err()),
            };
            let reason = context.disconnect.take();
            let commit = failure.is_none();
            ((failure, reason), commit)
        });
        if matches!(
            failure,
            Some(CallbackFailure::Panicked | CallbackFailure::Poisoned)
        ) {
            // The shared boundary reported the panic. Do not disconnect the peer.
            return;
        }
        if let Some(CallbackFailure::Refused(error)) = failure.as_ref().filter(|_| incoming.raw) {
            // A raw channel's bytes come from any client; one declaring mod's
            // refusal rolls back its own work only, and the next mod still runs.
            log::warn!(
                "Mod {} failed on raw channel {}: {error}",
                incoming.receiver.owner(),
                incoming.id.0
            );
        } else if let Some(CallbackFailure::Refused(error)) = failure {
            // The reason goes to the log; the player is told only which mod's handler failed.
            log::warn!("payload {} failed: {error}", incoming.id.0);
            endpoint.disconnect(Text::translate(
                "disconnect.genericReason",
                vec![Text::literal(format!(
                    "a mod's payload handler failed ({})",
                    sunrise_sim::raw_payloads::mod_of(&incoming.id)
                ))],
            ));
        } else if let Some(reason) = reason {
            endpoint.disconnect(reason);
        }
        // The rest of Incoming releases the turn and ingress credit after publication/rollback.
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> PayloadTransportGameExt1<'__sg> for G {}

struct MainContext<'a, 'resources, S: crate::game::SideGame<'resources> + 'a> {
    at: S::At<'a>,
    epoch: &'a Arc<Epoch>,
    endpoint: Endpoint,
    receiver: &'a mod_api::__private::game::PayloadReceiver,
    disconnect: Option<Text>,
    failure: Option<CallbackFailure>,
    pub resource_lifetime: std::marker::PhantomData<fn(&'resources ()) -> &'resources ()>,
}
impl<'__carrier, 'a, S: crate::game::SideGame<'__carrier> + 'a> IPayloadContext
    for MainContext<'a, '__carrier, S>
{
    fn player(&self) -> Result<PlayerRef, PayloadContextError> {
        if !self.epoch.active() || self.disconnect.is_some() {
            return Err(PayloadContextError::Disconnected);
        }
        if self.epoch.phase == Phase::Configuration {
            return Err(PayloadContextError::NoPlayer);
        }
        self.endpoint
            .transport()
            .player()
            .ok_or(PayloadContextError::NoPlayer)
    }
    fn flow(&self) -> PayloadDirection {
        match self.endpoint.side() {
            Side::Client => PayloadDirection::ToClient,
            Side::Server => PayloadDirection::ToServer,
        }
    }
    fn protocol(&self) -> PayloadProtocol {
        match self.epoch.phase {
            Phase::Configuration => PayloadProtocol::Configuration,
            Phase::Play => PayloadProtocol::Play,
        }
    }
    fn connection_type(&self) -> mod_api::ConnectionType {
        self.epoch.peer.connection_type()
    }
    fn server_host(&mut self) -> Result<&mut dyn mod_api::ServerHost, PayloadContextError> {
        if !self.epoch.active() || self.disconnect.is_some() {
            return Err(PayloadContextError::Disconnected);
        }
        if self.endpoint.side() != Side::Server {
            return Err(PayloadContextError::WrongSide);
        }
        crate::game::SideAt::as_server_host_mut(&mut self.at).ok_or(PayloadContextError::WrongSide)
    }
    fn client_host(&mut self) -> Result<&mut dyn mod_api::ClientHost, PayloadContextError> {
        if !self.epoch.active() || self.disconnect.is_some() {
            return Err(PayloadContextError::Disconnected);
        }
        if self.endpoint.side() != Side::Client {
            return Err(PayloadContextError::WrongSide);
        }
        crate::game::SideAt::as_client_host_mut(&mut self.at).ok_or(PayloadContextError::WrongSide)
    }
    fn reply(
        &mut self,
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<PayloadAccepted, PayloadSendError> {
        if self.disconnect.is_some() {
            return Err(PayloadSendError::Disconnected);
        }
        let (game, lp) = crate::game::SideAt::parts(&mut self.at);
        game.queue_payload(lp, self.endpoint.clone(), self.epoch.clone(), id, bytes)
    }
    fn check_payload_token(&self, token: &mod_api::PayloadToken) -> Result<(), PayloadSendError> {
        mod_api::__private::game::check_payload_token(token)
    }
    /// The main thread's group send is transactional, as every main-thread send.
    fn send_to(
        &mut self,
        players: &[PlayerRef],
        id: &PayloadId,
        bytes: PayloadBytes,
    ) -> Result<u32, PayloadSendError> {
        if self.disconnect.is_some() {
            return Err(PayloadSendError::Disconnected);
        }
        if self.endpoint.side() != Side::Server {
            return Err(PayloadSendError::WrongDirection(id.clone()));
        }
        if self.endpoint.transport().local.droppable(&id.0).is_none() {
            return Err(PayloadSendError::NotDroppable(id.clone()));
        }
        let (game, lp) = crate::game::SideAt::parts(&mut self.at);
        Ok(game.players_send_payload(lp, players, id, bytes))
    }
    fn finish_configuration_task(
        &mut self,
        task_type: &Identifier,
    ) -> Result<(), ConfigurationTaskError> {
        if self.endpoint.side() != Side::Server || self.epoch.phase != Phase::Configuration {
            return Err(ConfigurationTaskError::WrongContext);
        }
        if self.disconnect.is_some() || !self.epoch.active() {
            return Err(ConfigurationTaskError::Disconnected);
        }
        let session = match self.endpoint.configuration_session() {
            Some(weak) => weak.upgrade().ok_or(ConfigurationTaskError::Disconnected)?,
            None => return Err(ConfigurationTaskError::NotRunning),
        };
        if self
            .endpoint
            .transport()
            .epoch()
            .is_none_or(|epoch| !Arc::ptr_eq(&epoch, self.epoch))
        {
            return Err(ConfigurationTaskError::Disconnected);
        }
        session.finish_type(task_type)
    }
    fn disconnect(&mut self, reason: Text) {
        self.disconnect = Some(reason);
    }
    fn enqueue_work(
        &mut self,
        work: Arc<dyn PayloadWork>,
    ) -> Result<PayloadWorkStatus, PayloadContextError> {
        if !self.epoch.active() || self.disconnect.is_some() {
            if let Err(error) = self.receiver.dispose_work(work) {
                self.failure = Some(error);
            }
            return Err(PayloadContextError::Disconnected);
        }
        let receiver = self.receiver.clone();
        if let Err(error) = receiver.run_work(work, self) {
            // Preserve the first panic even if the caller catches or overwrites its
            // error by attempting more work on the now-disabled callback.
            if !matches!(
                self.failure,
                Some(CallbackFailure::Panicked | CallbackFailure::Poisoned)
            ) {
                self.failure = Some(error);
            }
            return Err(PayloadContextError::Disconnected);
        }
        Ok(PayloadWorkStatus::Complete)
    }
    fn with_current_transaction_scope(
        &mut self,
        callback: &mut dyn for<'loan> FnMut(
            &'loan mut dyn IPayloadContext,
            &'loan TransactionContext,
        ),
    ) -> Result<(), TransactionUnavailable> {
        if !self.epoch.active() || self.disconnect.is_some() || self.endpoint.side() != Side::Server
        {
            return Err(TransactionUnavailable);
        }
        let frame = crate::game::SideAt::parts(&mut self.at)
            .0
            .current_storage_frame()
            .ok_or(TransactionUnavailable)?;
        frame.lend(|tx| callback(self, tx));
        Ok(())
    }

    fn with_transaction_scope(
        &mut self,
        callback: &mut dyn for<'loan> FnMut(
            &'loan mut dyn IPayloadContext,
            &'loan TransactionContext,
        ) -> bool,
    ) -> Result<bool, TransactionScopeError> {
        if !self.epoch.active() || self.disconnect.is_some() || self.endpoint.side() != Side::Server
        {
            return Err(TransactionScopeError::Unavailable);
        }
        let epoch = self.epoch;
        let endpoint = self.endpoint.clone();
        let receiver = self.receiver;
        let (game, lp) = crate::game::SideAt::parts(&mut self.at);
        let settled = game.scoped_storage(lp, |game, lp, tx| {
            let mut inner: MainContext<'_, '_, S> = MainContext {
                at: game.at(lp),
                epoch,
                endpoint,
                receiver,
                disconnect: None,
                failure: None,
                resource_lifetime: std::marker::PhantomData,
            };
            callback(&mut inner, tx).then_some((inner.disconnect, inner.failure))
        })?;
        if let Some((disconnect, failure)) = settled {
            if let Some(reason) = disconnect {
                self.disconnect = Some(reason);
            }
            if let Some(error) = failure {
                self.failure = Some(error);
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;

use crate::game::transactions::TransactionsGameExt as _;
