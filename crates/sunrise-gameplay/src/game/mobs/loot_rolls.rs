//! Entity loot rolls: the level random lent for one roll over the server's loot operands.

use super::commands::Target;
use crate::game::ServerGame;
use crate::game::loot_facts::{
    EntityReadScope, LootShares, OwnedPlayerReads, OwnedPlayerSnapshot, RollCapture,
    StoreEntityReads, level_id_for_loan, loot_operands,
};
use crate::game::server_side::level_loan::{LevelLoanScope, LoanFault};
use crate::game::server_side::levels::LevelId;
use crate::game::server_side::{ServerTurn, players::PlayerKey};
use mod_api::{EntityId, EntityRef, LivingRef};
use std::num::NonZeroI64;
use sunrise_core::geometry::Vec3;
use sunrise_core::identifier::Identifier;
use sunrise_core::random::{LevelRandom, SeededLootRandom, XoroshiroRandom};
use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
use sunrise_gameplay_common::game::creatures::death_source::death_hurt_source;
use sunrise_items::items::ItemStack;
use sunrise_items::loot_caps::ItemCaps;
use sunrise_level::random_source::seeded_loot;
use sunrise_level::world::loan::RandomLoan;
use sunrise_sim::health::HurtSource;
use sunrise_sim::store::key::EntityKey;
use sunrise_world::loot::access::{
    DamageFacts, LevelRead, LootCx, LootEntityFacts, LootError, LootFacts, LootOps, LootParam,
    LootSession, LootStreams, ParamSet,
};
use sunrise_world::loot::bind::LootGeneration;
use sunrise_world::loot::roll_random::RollRandom;
use sunrise_world::loot::tree::TableId;
use sunrise_world::loot::{LootAbilityTool, LootToolAccess, eval};

/// One loot-context entity, resolved before the roll borrows the game.
pub(in crate::game) enum Subject {
    Store { key: EntityKey, baby: bool },
    Player(OwnedPlayerSnapshot),
}

/// A `Subject` paired with the live level reads its facts answer from.
pub(in crate::game) enum SubjectReads<'a> {
    Store(StoreEntityReads<'a>),
    Player(OwnedPlayerReads<'a>),
}

impl SubjectReads<'_> {
    pub(in crate::game) fn facts(&self) -> LootEntityFacts<'_> {
        match self {
            Self::Store(reads) => reads.facts(),
            Self::Player(reads) => reads.facts(),
        }
    }
}

impl Subject {
    /// None for a store entity that is gone or whose type has no registry row.
    pub(in crate::game) fn reads<'a>(
        &'a self,
        scope: EntityReadScope<'a>,
    ) -> Option<SubjectReads<'a>> {
        match self {
            Self::Store { key, baby } => {
                StoreEntityReads::new(scope, *key, *baby).map(SubjectReads::Store)
            }
            Self::Player(snapshot) => Some(SubjectReads::Player(snapshot.reads(scope))),
        }
    }
}

fn project<'a>(
    subject: Option<&'a Subject>,
    scope: EntityReadScope<'a>,
) -> Result<Option<SubjectReads<'a>>, RollFailure> {
    subject
        .map(|subject| subject.reads(scope).ok_or(RollFailure::Subject))
        .transpose()
}

/// `LootContextParams.DAMAGE_SOURCE`: its type and where it struck from.
pub(in crate::game) struct DamageRoll<'a> {
    pub kind: &'a str,
    pub source_pos: Option<Vec3>,
}

/// What a mod listening to `enchanted_entity_loot` is handed (`EnchantedEntityLootEvent`).
pub(in crate::game) struct EntityAsk<'a> {
    pub entity: LivingRef,
    pub source: &'a HurtSource<'a>,
    /// The roll's attacking entity, as the mod is handed it.
    pub attacker: Option<EntityRef>,
}

/// One roll of a table with the context an entity's loot reads; each present field joins the parameter set.
#[derive(Default)]
pub(in crate::game) struct EntityRoll<'a> {
    pub table: &'a str,
    pub origin: Option<[f64; 3]>,
    pub tool: Option<&'a ItemStack>,
    pub this: Option<&'a Subject>,
    pub attacker: Option<&'a Subject>,
    pub direct_attacker: Option<&'a Subject>,
    /// `LAST_DAMAGE_PLAYER` with the luck it brings.
    pub credited: Option<(&'a Subject, f32)>,
    /// `LootParams.withLuck` of a roll with no credited player; `credited`'s luck wins when present.
    pub luck: f32,
    pub damage: Option<DamageRoll<'a>>,
    pub seed: Option<NonZeroI64>,
    /// Asks a mod listening to `enchanted_entity_loot` for each attacker enchantment level the table reads.
    pub ask: Option<EntityAsk<'a>>,
}

impl<'a> EntityRoll<'a> {
    /// The entities the roll reads, each as the loot context names it.
    fn subjects(&self) -> impl Iterator<Item = &'a Subject> {
        [
            self.this,
            self.attacker,
            self.direct_attacker,
            self.credited.map(|(subject, _)| subject),
        ]
        .into_iter()
        .flatten()
    }
}

/// Why a roll produced no stacks.
#[derive(Debug)]
pub(in crate::game) enum RollFailure {
    NotLoaded,
    NoTables,
    UnknownTable,
    UnknownDamage,
    Subject,
    Loan(String),
    Loot(LootError),
}

impl std::fmt::Display for RollFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotLoaded => f.write_str("the level is not loaded"),
            Self::NoTables => f.write_str("the world's loot tables are not loaded"),
            Self::UnknownTable => f.write_str("the loot table does not exist"),
            Self::UnknownDamage => f.write_str("the damage type has no registry row"),
            Self::Subject => f.write_str("a loot entity is stale or has no registry row"),
            Self::Loan(error) => write!(f, "the level random was not lent cleanly: {error}"),
            Self::Loot(error) => write!(f, "{error}"),
        }
    }
}

fn loan_failure(fault: LoanFault) -> RollFailure {
    RollFailure::Loan(format!("{fault:?}"))
}

/// A stack a roll keeps when its caller drops empties.
pub(in crate::game) fn kept(stack: &ItemStack) -> bool {
    stack.count > 0 && &*stack.item != "minecraft:air"
}

/// `/loot ... kill`'s roll (`LootCommand.dropKillLoot`).
pub(in crate::game) struct KillRoll<'a> {
    pub(in crate::game) table: &'a str,
    pub(in crate::game) target: Target,
    /// `LootContextParams.ATTACKING_ENTITY`: the command's source.
    pub(in crate::game) killer: Option<Target>,
    /// `LootContextParams.LAST_DAMAGE_PLAYER` is set.
    pub(in crate::game) by_player: bool,
    pub(in crate::game) held: Option<&'a ItemStack>,
    pub(in crate::game) keep_empty: bool,
}

fn table_id(generation: &LootGeneration, table: &str) -> Result<TableId, RollFailure> {
    Identifier::parse(table)
        .ok()
        .and_then(|id| generation.table_id(&id))
        .ok_or(RollFailure::UnknownTable)
}

/// The roll's `LootFacts` over the level reads `scope` answers from, for one stretch of the roll.
fn with_facts<R>(
    roll: &EntityRoll<'_>,
    scope: EntityReadScope<'_>,
    f: impl FnOnce(&LootFacts<'_>) -> R,
) -> Result<R, RollFailure> {
    let this = project(roll.this, scope)?;
    let attacker = project(roll.attacker, scope)?;
    let direct = project(roll.direct_attacker, scope)?;
    let credited = project(roll.credited.map(|(subject, _)| subject), scope)?;
    let damage = roll
        .damage
        .as_ref()
        .map(|damage| -> Result<DamageFacts<'_>, RollFailure> {
            let row = scope
                .tags
                .damage_row_of(damage.kind)
                .ok_or(RollFailure::UnknownDamage)?;
            Ok(DamageFacts {
                row,
                direct: direct.as_ref().map(SubjectReads::facts),
                causing: attacker.as_ref().map(SubjectReads::facts),
                source_pos: damage.source_pos,
            })
        })
        .transpose()?;
    let set = [
        (roll.origin.is_some(), LootParam::Origin),
        (this.is_some(), LootParam::ThisEntity),
        (roll.tool.is_some(), LootParam::Tool),
        (credited.is_some(), LootParam::LastDamagePlayer),
        (damage.is_some(), LootParam::DamageSource),
        (attacker.is_some(), LootParam::AttackingEntity),
        (direct.is_some(), LootParam::DirectAttackingEntity),
    ]
    .into_iter()
    .filter(|(present, _)| *present)
    .fold(ParamSet::default(), |set, (_, param)| set.with(param));
    let facts = LootFacts {
        set,
        origin: roll.origin.map(|[x, y, z]| Vec3::new(x, y, z)),
        this: this.as_ref().map(SubjectReads::facts),
        interacting: None,
        attacker: attacker.as_ref().map(SubjectReads::facts),
        direct_attacker: direct.as_ref().map(SubjectReads::facts),
        last_damage_player: credited.as_ref().map(SubjectReads::facts),
        damage,
        tool: roll.tool.map(|tool| tool as &dyn LootToolAccess),
        explosion_radius: None,
        block: None,
        enchantment_level: None,
        target: None,
        tool_extra: roll.tool.map(|tool| tool as &dyn LootAbilityTool),
        enchantment_active: None,
        container: None,
        luck: roll.credited.map_or(roll.luck, |(_, luck)| luck),
    };
    Ok(f(&facts))
}

/// The roll nobody is asked about, in one stretch on the lent level random, the table's sequence or the roll's seed.
fn roll_on_loan(
    game: &mut ServerGame<'_>,
    lp: &ServerTurn,
    loan: &mut RandomLoan,
    roll: &EntityRoll<'_>,
    capture: &RollCapture,
) -> Result<Vec<ItemStack>, RollFailure> {
    let mut operands = loot_operands(game, lp).ok_or(RollFailure::NoTables)?;
    let items = operands.items;
    let generation = items.loot_generation();
    let table = table_id(generation, roll.table)?;
    let scope = operands.entity_scope_with(capture);
    with_facts(roll, scope, |facts| {
        let (reads, mut pool, mut effects, caps) = operands.split();
        let streams = match roll.seed {
            Some(seed) => LootStreams::Seeded(seed),
            None => LootStreams::Level {
                level: &mut loan.random,
                sequences: &mut pool,
            },
        };
        eval::roll_root(
            generation,
            table,
            streams,
            LootOps {
                facts,
                reads: &reads,
                items: &caps,
                dynamic: None,
                effects: &mut effects,
            },
        )
    })?
    .map(|rolled| rolled.stacks)
    .map_err(RollFailure::Loot)
}

/// What a listened roll draws from: the level random its scope lends, a sequence lent out of the pool, or the roll's seed.
enum ListenedStream {
    Level,
    Sequence {
        id: String,
        lent: Option<XoroshiroRandom>,
    },
    Seeded(SeededLootRandom),
}

impl ListenedStream {
    fn random<'a>(
        &'a mut self,
        level: &'a mut LevelRandom,
    ) -> Result<&'a mut dyn RollRandom, LootError> {
        match self {
            Self::Level => Ok(level),
            Self::Sequence {
                lent: Some(random), ..
            } => Ok(random),
            Self::Sequence { id, lent: None } => Err(LootError::Owner(format!(
                "the random sequence {id} is not lent to the roll"
            ))),
            Self::Seeded(random) => Ok(random),
        }
    }
}

/// A roll with a mod listening to `enchanted_entity_loot`: each stretch rebuilds the live operands, and the mod is asked with the game whole.
struct ListenedRoll<'r, 's, 'g, 'c> {
    scope: &'r mut LevelLoanScope<'s, 'g, RandomLoan>,
    shares: &'r LootShares,
    caps: &'r ItemCaps<'c>,
    roll: &'r EntityRoll<'r>,
    ask: &'r EntityAsk<'r>,
    capture: &'r RollCapture,
    stream: ListenedStream,
    world_seed: i64,
    /// The first reason the owner refused, so the roll fails as an unasked one would.
    failure: Option<RollFailure>,
}

fn fail(failure: &mut Option<RollFailure>, fault: RollFailure) -> LootError {
    let error = LootError::Owner(fault.to_string());
    failure.get_or_insert(fault);
    error
}

impl ListenedRoll<'_, '_, '_, '_> {
    /// Lends the table's sequence out of the pool until the next ask.
    fn lend_sequence(&mut self) -> Result<(), LootError> {
        let ListenedStream::Sequence { id, lent } = &mut self.stream else {
            return Ok(());
        };
        let seed = self.world_seed;
        match self
            .scope
            .run(|game, _, _| game.server.rand_sequences.lend(id.as_str(), seed))
        {
            Ok(random) => {
                *lent = Some(random);
                Ok(())
            }
            Err(fault) => Err(fail(&mut self.failure, loan_failure(fault))),
        }
    }

    /// Gives the lent sequence back to the pool, where the mod's host or the save reach it.
    fn return_sequence(&mut self) -> Result<(), LootError> {
        let ListenedStream::Sequence { id, lent } = &mut self.stream else {
            return Ok(());
        };
        let Some(random) = lent.take() else {
            return Ok(());
        };
        let mut back = Some(random);
        let returned = self.scope.run(|game, _, _| {
            if let Some(random) = back.take() {
                game.server.rand_sequences.give_back(id.clone(), random);
            }
        });
        *lent = back;
        returned.map_err(|fault| fail(&mut self.failure, loan_failure(fault)))
    }

    /// `EnchantedEntityLootEvent` with the level random parked in the level, so a draw the mod makes lands in it.
    fn ask_parked(&mut self, enchantment: &Identifier, level: i32) -> Result<u32, LoanFault> {
        let ask = self.ask;
        self.scope.park()?;
        let asked = self.scope.run_parked(|game, lp| {
            let mut asked = level.max(0).unsigned_abs();
            game.native_enchanted_entity_loot(
                lp,
                ask.entity,
                ask.source,
                ask.attacker,
                enchantment,
                &mut asked,
            );
            asked
        })?;
        self.scope.resume()?;
        Ok(asked)
    }

    /// Rolls `table` over this session, giving the lent sequence back whatever the outcome.
    fn roll_root(
        &mut self,
        generation: &LootGeneration,
        table: TableId,
    ) -> Result<Vec<ItemStack>, LootError> {
        let rolled = self.lend_sequence().and_then(|()| {
            // A first stretch refuses a stale entity or an unknown damage type before anything is drawn.
            self.with(|_| Ok(()))?;
            eval::roll_root_in(generation, table, &mut *self)
        });
        let returned = self.return_sequence();
        rolled.and_then(|root| returned.map(|()| root.stacks))
    }
}

impl<'r, 'c> LootSession<'r, ItemCaps<'c>> for ListenedRoll<'r, '_, '_, 'c> {
    fn items(&self) -> &'r ItemCaps<'c> {
        self.caps
    }

    fn with<R>(
        &mut self,
        f: impl FnOnce(&mut LootCx<'_, '_, ItemCaps<'c>>) -> Result<R, LootError>,
    ) -> Result<R, LootError> {
        let Self {
            scope,
            shares,
            caps,
            roll,
            capture,
            stream,
            failure,
            ..
        } = self;
        let ran = scope.run(
            |game, lp, loan| -> Result<Result<R, LootError>, RollFailure> {
                let mut operands = shares.operands(game, lp).ok_or(RollFailure::NoTables)?;
                let entities = operands.entity_scope_with(capture);
                with_facts(roll, entities, |facts| -> Result<R, LootError> {
                    let (reads, mut effects) = operands.split_live();
                    let mut cx = LootCx {
                        ops: LootOps {
                            facts,
                            reads: &reads,
                            items: *caps,
                            dynamic: None,
                            effects: &mut effects,
                        },
                        stream: stream.random(&mut loan.random)?,
                    };
                    f(&mut cx)
                })
            },
        );
        match ran {
            Ok(Ok(stepped)) => stepped,
            Ok(Err(fault)) => Err(fail(failure, fault)),
            Err(fault) => Err(fail(failure, loan_failure(fault))),
        }
    }

    fn level(&mut self, read: LevelRead<'_>) -> Result<i32, LootError> {
        let LevelRead::Attacker { enchantment, level } = read else {
            return Ok(read.level());
        };
        self.return_sequence()?;
        let asked = self
            .ask_parked(enchantment, level)
            .map_err(|fault| fail(&mut self.failure, loan_failure(fault)))?;
        self.lend_sequence()?;
        Ok(i32::try_from(asked).unwrap_or(i32::MAX))
    }
}

impl ServerGame<'_> {
    /// `target` as a loot-context entity: a player's snapshot, else a store entity's key; None for a stale or unprojectable one.
    pub(in crate::game) fn loot_subject(&self, lp: &ServerTurn, target: Target) -> Option<Subject> {
        match target {
            Target::Player => self.player_loot_subject(
                lp,
                self.server.players.actor().unwrap_or(PlayerKey::CONSOLE),
            ),
            Target::Guest(conn) => {
                let key = self.server.lan.as_ref()?.hub.guest(conn)?.player;
                self.player_loot_subject(lp, key)
            }
            other => {
                let id = u32::try_from(self.network_entity_id(lp, other)?).ok()?;
                let key = lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()?;
                let baby = matches!(other, Target::Mob(_))
                    && lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get(key)
                        .is_some_and(|m| m.is_baby());
                Some(Subject::Store { key, baby })
            }
        }
    }

    /// The loot facts of the player record `key`, copied so the roll may borrow the game mutably.
    pub(in crate::game) fn player_loot_subject(
        &self,
        lp: &ServerTurn,
        key: PlayerKey,
    ) -> Option<Subject> {
        let players = &self.server.players;
        let name = match players.identity(key) {
            Some(identity) => &*identity.name,
            None if players.actor().unwrap_or(PlayerKey::CONSOLE) == key => {
                self.acting_player_name(lp)
            }
            None => return None,
        };
        let tags = self.server.world_tables.0.as_ref()?.tag_generation();
        let view = self.view_player(lp, key).ok()?;
        OwnedPlayerSnapshot::from_view(&view, tags, name, self.common.level.player_uuid)
            .map(Subject::Player)
    }

    /// The handle of whatever `target` names now, for a mod's event.
    fn loot_target_ref(&self, lp: &ServerTurn, target: Target) -> Option<EntityRef> {
        let wire = u32::try_from(self.network_entity_id(lp, target)?).ok()?;
        self.server_mint_entity(lp, wire)
    }

    /// The entity `/loot ... kill` names, with a mod to ask: `EnchantedEntityLootEvent` needs a `LivingEntity`, and any other entity's table is not asked about.
    pub(in crate::game) fn listened_kill_target(
        &self,
        lp: &ServerTurn,
        target: Target,
    ) -> Option<LivingRef> {
        if !mod_api::__private::listened(mod_api::HookId::EnchantedEntityLoot) {
            return None;
        }
        let (Target::Mob(_) | Target::Stand(_) | Target::Dragon(_) | Target::Guest(_)) = target
        else {
            return None;
        };
        self.loot_target_ref(lp, target).map(LivingRef::new)
    }

    /// `LootTable.getRandomItems` of `roll.table`, on the level random lent for it, the table's sequence or the roll's seed.
    pub(in crate::game) fn roll_entity_loot(
        &mut self,
        lp: &mut ServerTurn,
        roll: &EntityRoll<'_>,
    ) -> Result<Vec<ItemStack>, RollFailure> {
        let level = level_id_for_loan(self, lp).ok_or(RollFailure::NotLoaded)?;
        let listened = mod_api::__private::listened(mod_api::HookId::EnchantedEntityLoot);
        let needs = self.table_read_needs(roll.table);
        let capture = self.capture_roll(lp, needs, roll.subjects());
        if let Some(ask) = roll.ask.as_ref().filter(|_| listened) {
            return self.roll_listened(lp, level, roll, ask, &capture);
        }
        let mut scope = LevelLoanScope::<RandomLoan>::open(&mut *self, lp, level)
            .map_err(|error| RollFailure::Loan(format!("{error:?}")))?;
        let rolled = scope.run(|game, lp, loan| roll_on_loan(game, &*lp, loan, roll, &capture));
        let settled = scope.finish();
        settled.map_err(loan_failure)?;
        rolled.map_err(loan_failure)?
    }

    /// The roll with a mod to ask: its tables are shared before the level random is lent, so each stretch borrows only the live level.
    fn roll_listened(
        &mut self,
        lp: &mut ServerTurn,
        level: LevelId,
        roll: &EntityRoll<'_>,
        ask: &EntityAsk<'_>,
        capture: &RollCapture,
    ) -> Result<Vec<ItemStack>, RollFailure> {
        let shares = LootShares::of(self).ok_or(RollFailure::NoTables)?;
        let generation = shares.generation();
        let table = table_id(generation, roll.table)?;
        let stream = match (roll.seed, eval::table_sequence(generation, table)) {
            (Some(seed), _) => ListenedStream::Seeded(seeded_loot(seed.get())),
            (None, Some(sequence)) => ListenedStream::Sequence {
                id: sequence.as_str().to_owned(),
                lent: None,
            },
            (None, None) => ListenedStream::Level,
        };
        let registries = shares.registries();
        let caps = shares.caps(&registries);
        let world_seed = self.common.level.seed;
        let mut scope = LevelLoanScope::<RandomLoan>::open(&mut *self, lp, level)
            .map_err(|error| RollFailure::Loan(format!("{error:?}")))?;
        let mut session = ListenedRoll {
            scope: &mut scope,
            shares: &shares,
            caps: &caps,
            roll,
            ask,
            capture,
            stream,
            world_seed,
            failure: None,
        };
        let rolled = session.roll_root(generation, table);
        let failure = session.failure.take();
        let settled = scope.finish();
        settled.map_err(loan_failure)?;
        if let Some(failure) = failure {
            return Err(failure);
        }
        rolled.map_err(RollFailure::Loot)
    }

    /// The drops of `/loot ... kill`: the damage is `magic()`, as vanilla's, whose source names nobody, so the attacker is the command's.
    pub(in crate::game::server_side) fn roll_kill_loot(
        &mut self,
        lp: &mut ServerTurn,
        kill: KillRoll<'_>,
    ) -> Vec<ItemStack> {
        let KillRoll {
            table,
            target,
            killer,
            by_player,
            held,
            keep_empty,
        } = kill;
        let this = self.loot_subject(lp, target);
        let attacker = killer.and_then(|killer| self.loot_subject(lp, killer));
        let credited = attacker.as_ref().filter(|_| by_player).map(|p| (p, 0.0));
        let source = death_hurt_source("minecraft:magic", 0);
        let ask = self
            .listened_kill_target(lp, target)
            .map(|entity| EntityAsk {
                entity,
                source: &source,
                attacker: killer.and_then(|killer| self.loot_target_ref(lp, killer)),
            });
        let roll = EntityRoll {
            table,
            tool: held,
            this: this.as_ref(),
            attacker: attacker.as_ref(),
            credited,
            damage: Some(DamageRoll {
                kind: source.damage_type,
                source_pos: None,
            }),
            ask,
            ..EntityRoll::default()
        };
        match self.roll_entity_loot(lp, &roll) {
            Ok(mut stacks) => {
                if !keep_empty {
                    stacks.retain(kept);
                }
                stacks
            }
            Err(error) => {
                log::error!("loot kill of {table}: {error}");
                Vec::new()
            }
        }
    }

    /// One roll of `table` with `origin`, `held` as TOOL, `this` as THIS_ENTITY when given and `luck` as `LootParams.withLuck` (0 for none); None for a missing table or a `this` that names nothing.
    pub(in crate::game::server_side) fn roll_table_at(
        &mut self,
        lp: &mut ServerTurn,
        table: &str,
        origin: Option<[f64; 3]>,
        held: Option<&ItemStack>,
        this: Option<Target>,
        luck: f32,
    ) -> Option<Vec<ItemStack>> {
        let this = match this {
            Some(target) => Some(self.loot_subject(lp, target)?),
            None => None,
        };
        let roll = EntityRoll {
            table,
            origin,
            tool: held,
            this: this.as_ref(),
            luck,
            ..EntityRoll::default()
        };
        match self.roll_entity_loot(lp, &roll) {
            Ok(stacks) => Some(stacks),
            Err(RollFailure::UnknownTable) => None,
            Err(error) => {
                log::error!("loot table {table}: {error}");
                None
            }
        }
    }
}
