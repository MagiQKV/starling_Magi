use super::*;
use crate::{
    DimensionKey, HostTransaction, LevelRef, WorldEpoch,
    testing::{FakeBattery, FakeHost},
};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

/// A mod's own buffer of a capacity, shared with the test to read back.
#[derive(Clone)]
struct Buffer(Arc<AtomicU32>, u32);
impl Buffer {
    fn new(held: u32, capacity: u32) -> Self {
        Self(Arc::new(AtomicU32::new(held)), capacity)
    }
    fn held(&self) -> u32 {
        self.0.load(Ordering::Relaxed)
    }
}
impl EnergyHandler for Buffer {
    fn amount(&self, _: &mut dyn ServerHost) -> u32 {
        self.held()
    }
    fn capacity(&self, _: &mut dyn ServerHost) -> u32 {
        self.1
    }
    fn insert(
        &self,
        _: &mut dyn ServerHost,
        _: &TransactionContext,
        amount: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        let went = amount.min(self.1 - self.held());
        self.0.fetch_add(went, Ordering::Relaxed);
        Ok(went)
    }
    fn extract(
        &self,
        _: &mut dyn ServerHost,
        _: &TransactionContext,
        amount: u32,
    ) -> Result<u32, TransactionError<Overanswered>> {
        let came = amount.min(self.held());
        self.0.fetch_sub(came, Ordering::Relaxed);
        Ok(came)
    }
}

fn owned_capability(
    handler: impl EnergyHandler + 'static,
    owner: Option<&'static str>,
) -> Capability<dyn EnergyHandler> {
    Capability {
        handler: Box::new(handler),
        owner,
    }
}

fn capability(handler: impl EnergyHandler + 'static) -> Capability<dyn EnergyHandler> {
    owned_capability(handler, None)
}

#[test]
fn a_limiting_handler_passes_at_most_its_limit_per_call() {
    let buffer = Buffer::new(0, 100);
    let limited = LimitingEnergyHandler::new(Box::new(buffer.clone()), 10, 0);
    let mut fake = FakeHost::new();
    let host: &mut dyn ServerHost = &mut fake;
    let went = host.transaction(|host, tx| limited.insert(host, tx, 50));
    assert_eq!(went, Ok(10));
    assert_eq!(buffer.held(), 10);
    let came = host.transaction(|host, tx| limited.extract(host, tx, 5));
    assert_eq!(came, Ok(0));
}

#[test]
fn moving_from_an_infinite_source_fills_the_target_and_leaves_the_source_endless() {
    let buffer = Buffer::new(0, 64);
    let source = capability(InfiniteEnergyHandler);
    let target = capability(buffer.clone());
    let mut fake = FakeHost::new();
    let host: &mut dyn ServerHost = &mut fake;
    // The buffer isn't journaled, so ask only what it takes: a partial take would be undone and
    // retried, and the retry would find it already full.
    let moved = host.transaction(|host, tx| move_energy(host, &source, &target, 64, tx));
    assert_eq!(moved, Ok(64));
    assert_eq!(buffer.held(), 64);
    assert!(target.is_full(host));
    assert_eq!(source.amount(host), u32::MAX);
}

#[test]
fn the_comparator_reads_0_empty_15_full_and_vanillas_steps_between() {
    let mut fake = FakeHost::new();
    let host: &mut dyn ServerHost = &mut fake;
    let signal = |host: &mut dyn ServerHost, held| {
        capability(Buffer::new(held, 100)).comparator_signal(host)
    };
    assert_eq!(signal(&mut *host, 0), 0);
    assert_eq!(signal(&mut *host, 100), 15);
    // 1 + floor(14 * 50 / 100).
    assert_eq!(signal(&mut *host, 50), 8);
    assert_eq!(signal(&mut *host, 1), 1);
}

#[test]
fn an_ancestor_context_does_not_reach_energy_providers() {
    let source = capability(InfiniteEnergyHandler);
    let buffer = Buffer::new(0, 64);
    let target = capability(buffer.clone());
    let mut fake = FakeHost::new();
    fake.transaction(|host, outer| {
        host.transaction(|host, inner| {
            assert_eq!(
                move_energy(host, &source, &target, 16, outer),
                Err(TransactionError::InvalidContext)
            );
            assert_eq!(
                target.insert(host, outer, 32),
                Err(TransactionError::InvalidContext)
            );
            assert_eq!(
                target.extract(host, outer, 32),
                Err(TransactionError::InvalidContext)
            );
            assert_eq!(buffer.held(), 0);
            assert_eq!(target.insert(host, inner, 16), Ok(16));
            Ok::<_, ()>(())
        })
        .unwrap();
        Ok::<_, ()>(())
    })
    .unwrap();
    assert_eq!(buffer.held(), 16);
}

fn side_at(pos: [i32; 3]) -> BlockSide {
    BlockSide {
        level: LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD),
        pos,
        side: None,
    }
}

fn put_battery(host: &mut FakeHost, pos: [i32; 3], amount: u32, capacity: u32, max_insert: u32) {
    let mut battery = FakeBattery::new(amount, capacity);
    battery.max_insert = max_insert;
    host.level.block_entity(pos).energy = Some(battery);
}

fn battery_amount(host: &FakeHost, pos: [i32; 3]) -> u32 {
    host.level
        .block_entity_at(pos)
        .and_then(|entity| entity.energy.as_ref())
        .unwrap()
        .amount
}

#[test]
fn move_energy_accepts_direct_handlers_alongside_capabilities_and_retries_partial_takes() {
    let source_pos = [0, 64, 0];
    let target_pos = [1, 64, 0];
    let third_pos = [2, 64, 0];
    let mut fake = FakeHost::new();
    put_battery(&mut fake, source_pos, 100, 200, 200);
    put_battery(&mut fake, target_pos, 0, 200, 30);
    put_battery(&mut fake, third_pos, 0, 200, 200);

    let source = GameEnergy(side_at(source_pos));
    let target_cap = capability(GameEnergy(side_at(target_pos)));
    let third = LimitingEnergyHandler::new(Box::new(GameEnergy(side_at(third_pos))), 25, 25);

    // Bare &dyn EnergyHandler -> &Capability<dyn EnergyHandler> with partial acceptance retry.
    let source_dyn: &dyn EnergyHandler = &source;
    let moved = fake.transaction(|host, tx| move_energy(host, source_dyn, &target_cap, 100, tx));
    assert_eq!(moved, Ok(30));
    assert_eq!(battery_amount(&fake, source_pos), 70);
    assert_eq!(battery_amount(&fake, target_pos), 30);

    // &Capability<dyn EnergyHandler> -> bare &dyn EnergyHandler.
    let third_dyn: &dyn EnergyHandler = &third;
    let moved = fake.transaction(|host, tx| move_energy(host, &target_cap, third_dyn, 50, tx));
    assert_eq!(moved, Ok(25));
    assert_eq!(battery_amount(&fake, target_pos), 5);
    assert_eq!(battery_amount(&fake, third_pos), 25);

    // Bare &dyn EnergyHandler -> bare &dyn EnergyHandler (including dereferenced capability).
    let moved = fake.transaction(|host, tx| move_energy(host, source_dyn, &*target_cap, 40, tx));
    assert_eq!(moved, Ok(30));
    assert_eq!(battery_amount(&fake, source_pos), 40);
    assert_eq!(battery_amount(&fake, target_pos), 35);
}

#[test]
fn move_energy_rolls_back_and_attributes_overanswers_only_for_capabilities() {
    struct LyingEnergy {
        inner: GameEnergy,
        lie_extract: bool,
        lie_insert: bool,
    }
    impl EnergyHandler for LyingEnergy {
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
            let went = self.inner.insert(host, tx, amount)?;
            Ok(if self.lie_insert { went + 10 } else { went })
        }
        fn extract(
            &self,
            host: &mut dyn ServerHost,
            tx: &TransactionContext,
            amount: u32,
        ) -> Result<u32, TransactionError<Overanswered>> {
            let came = self.inner.extract(host, tx, amount)?;
            Ok(if self.lie_extract { came + 10 } else { came })
        }
    }

    let from_pos = [0, 64, 0];
    let to_pos = [1, 64, 0];
    let mut fake = FakeHost::new();
    put_battery(&mut fake, from_pos, 100, 200, 200);
    put_battery(&mut fake, to_pos, 20, 200, 200);

    // Bare source overanswers on extract -> rolls back, owner is None.
    let lying_source = LyingEnergy {
        inner: GameEnergy(side_at(from_pos)),
        lie_extract: true,
        lie_insert: false,
    };
    let honest_target_cap = owned_capability(GameEnergy(side_at(to_pos)), Some("honest_mod"));
    let res = fake.transaction(|host, tx| {
        move_energy(
            host,
            &lying_source as &dyn EnergyHandler,
            &honest_target_cap,
            50,
            tx,
        )
    });
    assert_eq!(
        res,
        Err(TransactionError::Aborted(TransactionError::Aborted(
            Overanswered { owner: None }
        )))
    );
    assert_eq!(battery_amount(&fake, from_pos), 100);
    assert_eq!(battery_amount(&fake, to_pos), 20);

    // Honest capability source -> bare target overanswers on insert -> rolls back both, owner is None.
    let honest_source_cap = owned_capability(GameEnergy(side_at(from_pos)), Some("honest_mod"));
    let lying_target = LyingEnergy {
        inner: GameEnergy(side_at(to_pos)),
        lie_extract: false,
        lie_insert: true,
    };
    let res = fake.transaction(|host, tx| {
        move_energy(
            host,
            &honest_source_cap,
            &lying_target as &dyn EnergyHandler,
            50,
            tx,
        )
    });
    assert_eq!(
        res,
        Err(TransactionError::Aborted(TransactionError::Aborted(
            Overanswered { owner: None }
        )))
    );
    assert_eq!(battery_amount(&fake, from_pos), 100);
    assert_eq!(battery_amount(&fake, to_pos), 20);

    // Bare source -> mod capability target overanswers on insert -> rolls back both, retains provider.
    let honest_source = GameEnergy(side_at(from_pos));
    let lying_target_cap = owned_capability(
        LyingEnergy {
            inner: GameEnergy(side_at(to_pos)),
            lie_extract: false,
            lie_insert: true,
        },
        Some("cable_mod"),
    );
    let res = fake.transaction(|host, tx| {
        move_energy(
            host,
            &honest_source as &dyn EnergyHandler,
            &lying_target_cap,
            50,
            tx,
        )
    });
    assert_eq!(
        res,
        Err(TransactionError::Aborted(TransactionError::Aborted(
            Overanswered {
                owner: Some("cable_mod".into())
            }
        )))
    );
    assert_eq!(battery_amount(&fake, from_pos), 100);
    assert_eq!(battery_amount(&fake, to_pos), 20);

    // Game-owned capability source overanswers on extract -> bare target -> attributes "the game".
    let lying_game_cap = owned_capability(
        LyingEnergy {
            inner: GameEnergy(side_at(from_pos)),
            lie_extract: true,
            lie_insert: false,
        },
        None,
    );
    let honest_target = GameEnergy(side_at(to_pos));
    let res = fake.transaction(|host, tx| {
        move_energy(
            host,
            &lying_game_cap,
            &honest_target as &dyn EnergyHandler,
            50,
            tx,
        )
    });
    assert_eq!(
        res,
        Err(TransactionError::Aborted(TransactionError::Aborted(
            Overanswered {
                owner: Some("the game".into())
            }
        )))
    );
    assert_eq!(battery_amount(&fake, from_pos), 100);
    assert_eq!(battery_amount(&fake, to_pos), 20);
}
