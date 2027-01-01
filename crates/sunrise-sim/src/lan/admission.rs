use super::{LoginStage, NetEvent, Shared};
use crate::fast_hash::FxHashMap;
use std::{
    io,
    net::SocketAddr,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use sunrise_core::nbt::Tag;
use sunrise_protocol::{
    connection::{ConnReader, Socket},
    text::translatable,
};

const WAKE: mio::Token = mio::Token(0);
const PEER: mio::Token = mio::Token(1);
const SLOW_LOGIN: Duration = Duration::from_secs(30);
pub(super) const DUPLICATE_LOGIN: &str = "multiplayer.disconnect.duplicate_login";
pub(super) const SHUTDOWN: &str = "multiplayer.disconnect.server_shutdown";

#[derive(Default)]
pub(super) struct Admission {
    placed: Vec<Placed>,
    pending: FxHashMap<u32, Pending>,                 // LOOKUP
    waiters: FxHashMap<u32, (u128, Arc<mio::Waker>)>, // LOOKUP
}

struct Placed {
    conn: u32,
    uuid: u128,
    name: String,
}

struct Pending {
    uuid: u128,
    name: String,
    phase: PendingPhase,
    expected: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingPhase {
    WaitingForLeave,
    Configuring,
    Held,
}

pub(super) struct LoginAttempt {
    pub(super) conn: u32,
    shared: Arc<Shared>,
}

impl Drop for LoginAttempt {
    fn drop(&mut self) {
        let mut state = self.shared.admission.lock().unwrap();
        state.waiters.remove(&self.conn);
        if let Some(pending) = state.pending.get(&self.conn)
            && pending.phase != PendingPhase::Held
        {
            let pending = state.pending.remove(&self.conn);
            drop(state);
            self.shared.restore_expectation(pending);
        }
    }
}

impl Shared {
    fn login_gate(
        &self,
        stage: LoginStage,
        address: SocketAddr,
        uuid: u128,
        name: &str,
    ) -> Option<Tag> {
        self.config
            .gate
            .as_ref()
            .and_then(|gate| gate(stage, address, uuid, name))
    }

    pub(super) fn is_stopping(&self) -> bool {
        self.shutting_down.load(Ordering::Relaxed)
    }

    fn eligibility(
        &self,
        state: &Admission,
        own: Option<u32>,
        name: &str,
        gate: Option<Tag>,
        bypasses_limit: bool,
    ) -> Option<Tag> {
        if self.is_stopping() {
            return Some(translatable(SHUTDOWN, &[]));
        }
        if self.is_singleplayer_owner(name)
            && (state
                .placed
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(name))
                || state
                    .pending
                    .iter()
                    .any(|(&conn, p)| Some(conn) != own && p.name.eq_ignore_ascii_case(name)))
        {
            return Some(translatable("multiplayer.disconnect.name_taken", &[]));
        }
        if gate.is_some() {
            return gate;
        }
        let taken = match own {
            None => state.login_slots_taken(),
            Some(_) => {
                state.placed.len()
                    + state
                        .pending
                        .values()
                        .filter(|p| p.phase == PendingPhase::Held)
                        .count()
            }
        };
        (taken >= self.max_players() && !bypasses_limit)
            .then(|| translatable("multiplayer.disconnect.server_full", &[]))
    }

    fn bypasses_player_limit(&self, uuid: u128) -> bool {
        self.config
            .bypasses_limit
            .as_ref()
            .is_some_and(|bypass| bypass(uuid))
    }

    pub(super) fn verify_login(
        self: &Arc<Self>,
        conn: u32,
        address: SocketAddr,
        uuid: u128,
        name: &str,
    ) -> Result<(LoginAttempt, Vec<u32>), Tag> {
        if self.is_stopping() {
            return Err(translatable(SHUTDOWN, &[]));
        }
        let gate = self.login_gate(LoginStage::Verification, address, uuid, name);
        let bypass = self.bypasses_player_limit(uuid);
        let mut state = self.admission.lock().unwrap();
        if let Some(reason) = self.eligibility(&state, None, name, gate, bypass) {
            return Err(reason);
        }
        let victims: Vec<_> = state
            .placed
            .iter()
            .filter(|p| p.uuid == uuid)
            .map(|p| p.conn)
            .collect();
        state.pending.insert(
            conn,
            Pending {
                uuid,
                name: name.to_owned(),
                phase: if victims.is_empty() {
                    PendingPhase::Configuring
                } else {
                    PendingPhase::WaitingForLeave
                },
                expected: None,
            },
        );
        Ok((
            LoginAttempt {
                conn,
                shared: self.clone(),
            },
            victims,
        ))
    }

    /// ServerConfigurationPacketListenerImpl.handleConfigurationFinished, on the gameplay thread.
    pub fn configuration_refusal(
        &self,
        conn: u32,
        address: SocketAddr,
        uuid: u128,
        name: &str,
    ) -> Option<Tag> {
        {
            let state = self.admission.lock().unwrap();
            if state.placed.iter().any(|p| p.uuid == uuid)
                || state
                    .pending
                    .values()
                    .any(|p| p.phase == PendingPhase::Held && p.uuid == uuid)
            {
                return Some(translatable(DUPLICATE_LOGIN, &[]));
            }
        }
        if self.is_stopping() {
            return Some(translatable(SHUTDOWN, &[]));
        }
        let gate = self.login_gate(LoginStage::ConfigurationFinished, address, uuid, name);
        let bypass = self.bypasses_player_limit(uuid);
        self.eligibility(
            &self.admission.lock().unwrap(),
            Some(conn),
            name,
            gate,
            bypass,
        )
    }

    pub(super) fn hold_player(&self, conn: u32) {
        if let Some(pending) = self.admission.lock().unwrap().pending.get_mut(&conn) {
            pending.phase = PendingPhase::Held;
            pending.expected = None;
        }
    }

    pub(super) fn place_player(&self, conn: u32, uuid: u128, name: String) {
        let mut state = self.admission.lock().unwrap();
        state.pending.remove(&conn);
        if !state.placed.iter().any(|p| p.conn == conn) {
            state.placed.push(Placed { conn, uuid, name });
        }
    }

    /// Release this connection's admission only after gameplay has attempted its saves.
    pub fn finish_leave(&self, conn: u32) {
        let mut state = self.admission.lock().unwrap();
        let pending = state.pending.remove(&conn);
        if let Some(i) = state.placed.iter().position(|p| p.conn == conn) {
            let uuid = state.placed.remove(i).uuid;
            if !state.placed.iter().any(|p| p.uuid == uuid) {
                state.wake_waiters(|profile| profile == uuid);
            }
        }
        drop(state);
        self.restore_expectation(pending);
    }

    fn restore_expectation(&self, pending: Option<Pending>) {
        if let Some(pending) = pending
            && let Some(deadline) = pending.expected
            && let Some(table) = &self.config.arrivals
        {
            table.lock().unwrap_or_else(|e| e.into_inner()).put_back(
                pending.uuid,
                deadline,
                Instant::now(),
            );
        }
    }

    pub fn refuse_logins(&self) {
        let state = self.admission.lock().unwrap();
        self.shutting_down.store(true, Ordering::Relaxed);
        state.wake_waiters(|_| true);
    }

    pub fn online(&self) -> usize {
        self.admission.lock().unwrap().placed.len()
    }

    pub(super) fn online_profiles(&self) -> Vec<(u128, String)> {
        self.admission
            .lock()
            .unwrap()
            .placed
            .iter()
            .map(|p| (p.uuid, p.name.clone()))
            .collect()
    }

    pub(super) fn login_slots_taken(&self) -> usize {
        self.admission.lock().unwrap().login_slots_taken()
    }
}

impl Admission {
    fn login_slots_taken(&self) -> usize {
        self.placed.len()
            + self
                .pending
                .values()
                .filter(|p| p.phase != PendingPhase::WaitingForLeave)
                .count()
    }

    fn wake_waiters(&self, matches: impl Fn(u128) -> bool) {
        // ORDER-FREE: each matching waiter wakes independently
        for (uuid, wake) in self.waiters.values() {
            if matches(*uuid) {
                let _ = wake.wake();
            }
        }
    }
}

pub(super) enum LoginWait {
    Ready,
    Gone,
    Refused(Tag),
}

impl LoginAttempt {
    pub(super) fn take_expectation(&self, uuid: u128) -> bool {
        let Some(table) = &self.shared.config.arrivals else {
            return false;
        };
        let expected = table
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_until(uuid, Instant::now());
        let mut state = self.shared.admission.lock().unwrap();
        if let Some(pending) = state.pending.get_mut(&self.conn) {
            pending.expected = expected;
        }
        expected.is_some()
    }

    pub(super) fn wait_for_leave(
        &self,
        uuid: u128,
        victims: Vec<u32>,
        reader: &ConnReader,
    ) -> io::Result<LoginWait> {
        if victims.is_empty() {
            return Ok(LoginWait::Ready);
        }
        let mut poll = mio::Poll::new()?;
        let wake = Arc::new(mio::Waker::new(poll.registry(), WAKE)?);
        self.shared
            .admission
            .lock()
            .unwrap()
            .waiters
            .insert(self.conn, (uuid, wake.clone()));
        if self
            .shared
            .events
            .send(NetEvent::Duplicate(victims))
            .is_err()
        {
            return Ok(LoginWait::Gone);
        }
        let result = match reader.clone_socket().map_err(io::Error::other)? {
            Socket::Tcp(socket) => {
                let restore = socket.try_clone()?;
                socket.set_nonblocking(true)?;
                let mut socket = mio::net::TcpStream::from_std(socket);
                let result = (|| {
                    poll.registry()
                        .register(&mut socket, PEER, mio::Interest::READABLE)?;
                    self.wait(&mut poll, uuid, |events| {
                        events.iter().any(|event| {
                            event.token() == PEER && (event.is_read_closed() || event.is_error())
                        }) || match socket.peek(&mut [0]) {
                            Ok(size) => size == 0,
                            Err(error) => !matches!(
                                error.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                            ),
                        }
                    })
                })();
                restore.set_nonblocking(false)?;
                result
            }
            Socket::Memory(pipe) => {
                let weak = Arc::downgrade(&wake);
                pipe.on_ready(move || {
                    if let Some(wake) = weak.upgrade() {
                        let _ = wake.wake();
                    }
                });
                self.wait(&mut poll, uuid, |_| reader.peer_closed())
            }
        };
        self.shared
            .admission
            .lock()
            .unwrap()
            .waiters
            .remove(&self.conn);
        result
    }

    fn wait(
        &self,
        poll: &mut mio::Poll,
        uuid: u128,
        peer_closed: impl Fn(&mio::Events) -> bool,
    ) -> io::Result<LoginWait> {
        let deadline = Instant::now() + SLOW_LOGIN;
        let mut events = mio::Events::with_capacity(2);
        loop {
            if peer_closed(&events) {
                return Ok(LoginWait::Gone);
            }
            {
                let mut state = self.shared.admission.lock().unwrap();
                if self.shared.is_stopping() {
                    return Ok(LoginWait::Refused(translatable(SHUTDOWN, &[])));
                }
                if !state.placed.iter().any(|p| p.uuid == uuid) {
                    if let Some(pending) = state.pending.get_mut(&self.conn) {
                        pending.phase = PendingPhase::Configuring;
                    }
                    return Ok(LoginWait::Ready);
                }
            }
            let time = deadline.saturating_duration_since(Instant::now());
            if time.is_zero() {
                return Ok(LoginWait::Refused(translatable(
                    "multiplayer.disconnect.slow_login",
                    &[],
                )));
            }
            match poll.poll(&mut events, Some(time)) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            }
        }
    }
}
