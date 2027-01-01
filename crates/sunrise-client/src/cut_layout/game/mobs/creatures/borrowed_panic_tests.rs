use mod_api::__private::{HookPanicReport, take_hook_panics};
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use sunrise_gameplay_common::game::creatures::{Arc, Dim, Mob, MobEvent, Result, Vec3};
use sunrise_mod_runtime::attachments::{AttachmentType, Holder};
use sunrise_sim::mobs::MobSyncedWork;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};
use {
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Family {
    Damage,
    Shield,
    Totem,
    Movement,
    Goal,
    MountedGoal,
    Knockback,
    Landing,
}
impl Family {
    pub(crate) fn is_goal(self) -> bool {
        matches!(self, Self::Goal | Self::MountedGoal)
    }

    pub(crate) fn hook(self) -> &'static str {
        match self {
            Self::Damage => "living_incoming_damage",
            Self::Shield => "living_shield_block",
            Self::Totem => "living_use_totem",
            Self::Movement => "living_speed",
            Self::Knockback => "living_knockback",
            Self::Landing => "fall_on",
            Self::Goal | Self::MountedGoal => unreachable!("goals use the unwind fixture"),
        }
    }
}

#[derive(Debug)]
pub(crate) struct PanicToken(pub(in crate::game) u64);
pub(crate) const LEVEL_SEED: i64 = 0x5eed;
pub(crate) const FAILING_MOD: &str = "borrowed-panic";

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Proposal {
    Cancelled(bool),
    Blocked(bool),
    Speed(f32),
    FallMultiplier(f32),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OutputNotice {
    Guest(i32),
    Egg,
}

pub(crate) struct Probe {
    pub(crate) family: Family,
    pub(crate) retained: Mutex<Option<mod_api::AttachmentKey<i32>>>,
    pub(crate) calls: AtomicUsize,
    pub(crate) posts: Mutex<Vec<u32>>,
    pub(crate) first_proposal: Mutex<Option<Proposal>>,
    pub(crate) healthy_proposals: Mutex<Vec<Proposal>>,
    pub(crate) draw: Mutex<Option<i64>>,
    pub(crate) outputs: Mutex<Vec<OutputNotice>>,
    pub(crate) goal_payload: Mutex<Option<Box<PanicToken>>>,
}
impl Probe {
    pub(crate) fn goal_callback(&self, family: Family, target: bool) {
        if self.family == family && target {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let payload = self.goal_payload.lock().unwrap().take();
            if let Some(payload) = payload {
                eprintln!("BORROWED_NATIVE_REACHED:{family:?}");
                std::panic::resume_unwind(payload);
            }
        }
    }

    pub(crate) fn enter_failing(&self, input: Proposal) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.first_proposal.lock().unwrap() = Some(input);
    }

    pub(crate) fn progress(&self, host: &mut dyn mod_api::LevelRandomHost) {
        *self.draw.lock().unwrap() = host.with_random(|random| random.next_long());
        if let Some(retained) = self.retained.lock().unwrap().as_ref() {
            let _ = retained.set_in(host, Holder::Level, 314);
        }
    }
}

pub(crate) fn assert_panic_report(mod_id: &'static str, hook: &'static str) {
    assert_eq!(take_hook_panics(), [HookPanicReport { mod_id, hook }]);
}
pub(crate) struct GoalSpec {
    pub probe: Arc<Probe>,
    pub(crate) target: bool,
}
impl mod_api::Goal for GoalSpec {
    fn name(&self) -> &'static str {
        if self.target {
            "BorrowedTarget"
        } else {
            "BorrowedProbe"
        }
    }
    fn flags(&self) -> mod_api::GoalFlags {
        if self.target {
            mod_api::GoalFlags::TARGET
        } else {
            mod_api::GoalFlags::MOVE
        }
    }
    fn can_use(&mut self, _: &mut mod_api::GoalContext<'_>) -> bool {
        true
    }
    fn tick(&mut self, cx: &mut mod_api::GoalContext<'_>) {
        if self.probe.family == Family::MountedGoal {
            if !self.target {
                assert!(cx.move_to([3.0, 80.0, 0.5], 1.25));
                eprintln!("BORROWED_MOUNTED_MOVE_SUCCEEDED");
                self.probe
                    .goal_callback(Family::MountedGoal, cx.mob().entity().id().get() == 72);
            }
            return;
        }
        assert_eq!(
            cx.mob().entity().position(cx.host()),
            Some([2.0, 80.0, 0.5])
        );
        if !self.target {
            self.probe
                .goal_callback(Family::Goal, cx.mob().entity().id().get() == 72);
        }
    }
}
pub(crate) struct GoalPart(pub(crate) Arc<Probe>);
#[mod_api::sunrise_part]
impl mod_api::MobEffectPart for GoalPart {
    fn should_apply_effect_tick_this_tick(
        &self,
        _: &dyn mod_api::Host,
        event: &mut mod_api::ShouldApplyEffectTickThisTickEvent,
    ) {
        event.apply = self.0.family == Family::Knockback;
    }
    fn apply_effect_tick(
        &self,
        _: &dyn mod_api::Host,
        event: &mut mod_api::ApplyEffectTickEvent<'_>,
    ) {
        if self.0.family == Family::Knockback && event.entity == Some(72) {
            eprintln!("BORROWED_REAL_EFFECT_HURT");
            event.hurt("minecraft:mob_attack", 1.0);
        }
    }
}
pub(crate) struct FailingLanding(pub(crate) Arc<Probe>);
#[mod_api::sunrise_part]
impl mod_api::BlockPart for FailingLanding {
    fn fall_on(
        &self,
        host: &mut dyn mod_api::LevelRandomHost,
        event: &mut mod_api::FallOnEvent<'_>,
    ) {
        if event.entity == 72 {
            self.0
                .enter_failing(Proposal::FallMultiplier(event.damage_multiplier));
            self.0.progress(host);
            event.damage_multiplier = 0.0;
            panic!("borrowed landing callback");
        }
    }
}

pub(crate) struct HealthyLanding(pub(crate) Arc<Probe>);
#[mod_api::sunrise_part]
impl mod_api::BlockPart for HealthyLanding {
    fn fall_on(&self, _: &mut dyn mod_api::LevelRandomHost, event: &mut mod_api::FallOnEvent<'_>) {
        if event.entity == 72 {
            self.0
                .healthy_proposals
                .lock()
                .unwrap()
                .push(Proposal::FallMultiplier(event.damage_multiplier));
        }
    }
}
#[mod_api::sunrise_part]
impl mod_api::EntityPart for GoalPart {
    fn register_goals(
        &self,
        _host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::RegisterGoalsEvent<'_, '_>,
    ) {
        event.goals.add_target_goal(
            0,
            GoalSpec {
                probe: self.0.clone(),
                target: true,
            },
        );
        event.goals.add_goal(
            0,
            GoalSpec {
                probe: self.0.clone(),
                target: false,
            },
        );
    }
}
pub(crate) struct Hooks {
    pub(crate) probe: Arc<Probe>,
    pub(crate) panics: bool,
}
impl Hooks {
    pub(crate) fn hear(&self, family: Family, target: bool, input: Proposal) -> bool {
        if self.probe.family != family || !target {
            return false;
        }
        if self.panics {
            self.probe.enter_failing(input);
        } else {
            self.probe.healthy_proposals.lock().unwrap().push(input);
        }
        self.panics
    }
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for Hooks {
    fn item_spawn(&self, _: &mut dyn mod_api::ServerHost, event: &mut mod_api::ItemSpawnEvent<'_>) {
        if !self.panics && event.item == "minecraft:egg" {
            self.probe.outputs.lock().unwrap().push(OutputNotice::Egg);
        }
    }
    fn entity_tick_post(
        &self,
        _: mod_api::HostSide<'_>,
        event: &mut mod_api::EntityTickPostEvent<'_>,
    ) {
        if self.panics && is_fixture_mob(event.entity) {
            self.probe.posts.lock().unwrap().push(event.entity);
        }
    }
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        if self.probe.family == Family::Landing {
            let stone = r.block_key("minecraft:stone");
            if self.panics {
                r.block_part(stone, FailingLanding(self.probe.clone()));
            } else {
                r.block_part(stone, HealthyLanding(self.probe.clone()));
            }
        }
        if !self.panics {
            return;
        }
        let retained = r
            .register_attachment_type(mod_api::AttachmentDescriptor::new(
                "borrowed-panic:retained",
                || 0i32,
            ))
            .unwrap();
        *self.probe.retained.lock().unwrap() = Some(retained);
        if self.probe.family.is_goal() {
            r.entity_part("minecraft:zombie", GoalPart(self.probe.clone()));
        }
        if self.probe.family == Family::Knockback {
            let effect = r.effect_key("borrowed-panic:hit");
            r.mob_effect_part(&effect, GoalPart(self.probe.clone()))
                .unwrap();
        }
    }
    fn living_knockback(
        &self,
        host: &mut dyn mod_api::LevelRandomHost,
        event: &mut mod_api::LivingKnockbackEvent<'_>,
    ) -> mod_api::Flow {
        if self.hear(
            Family::Knockback,
            event.entity == 72,
            Proposal::Cancelled(event.cancelled),
        ) {
            self.probe.progress(host);
            event.cancelled = true;
            panic!("borrowed knockback callback");
        }
        mod_api::Flow::Continue
    }
    fn living_incoming_damage(
        &self,
        host: &mut dyn mod_api::HitHost,
        event: &mut mod_api::LivingIncomingDamageEvent<'_>,
    ) -> mod_api::Flow {
        if !self.panics && event.kind == "minecraft:player" {
            self.probe
                .outputs
                .lock()
                .unwrap()
                .push(OutputNotice::Guest(event.entity));
        }
        if self.hear(
            Family::Damage,
            event.entity == 72,
            Proposal::Cancelled(event.cancelled),
        ) {
            self.probe.progress(host);
            event.cancelled = true;
            panic!("borrowed incoming damage callback");
        }
        mod_api::Flow::Continue
    }
    fn living_shield_block(
        &self,
        host: &mut dyn mod_api::HitHost,
        event: &mut mod_api::LivingShieldBlockEvent<'_>,
    ) {
        if self.hear(
            Family::Shield,
            event.entity == 72,
            Proposal::Blocked(event.block.blocked),
        ) {
            self.probe.progress(host);
            event.block.blocked = true;
            event.block.blocked_damage = event.damage;
            panic!("borrowed shield callback");
        }
    }
    fn living_speed(
        &self,
        _: &dyn mod_api::LoopContext,
        event: &mut mod_api::LivingSpeedEvent<'_>,
    ) {
        if self.hear(
            Family::Movement,
            event.entity == 72,
            Proposal::Speed(event.speed),
        ) {
            event.speed += 1.0;
            panic!("borrowed movement callback");
        }
    }
    fn living_use_totem(
        &self,
        host: &mut dyn mod_api::HitHost,
        event: &mut mod_api::LivingUseTotemEvent<'_>,
    ) -> mod_api::Flow {
        if self.hear(
            Family::Totem,
            event.entity == 72,
            Proposal::Cancelled(event.cancelled),
        ) {
            self.probe.progress(host);
            event.cancelled = true;
            panic!("borrowed totem callback");
        }
        mod_api::Flow::Continue
    }
}
pub(crate) const VALUE: AttachmentType<i32> = AttachmentType {
    namespace: "borrowed-panic",
    name: "retained",
    default: || 0,
    codec: None,
    copy_on_death: false,
    sync_codec: None,
};
pub(crate) struct Scratch(pub(crate) std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Output {
    Quiet,
    Egg,
    Guest,
    Push,
    Mixed,
    Reset,
}
pub(crate) const FRESH_CASE: &str = "SUNRISE_BORROWED_PANIC_CASE";
pub(crate) const BOTH_LEVELS: &[&str] = &["overworld", "nether"];

pub(crate) fn fresh_dimension(test: &str, cases: &[&str]) -> Option<Dim> {
    let name = format!("cut_layout::game::creatures::borrowed_panic_tests::{test}");
    if run_fresh_cases(&name, FRESH_CASE, cases) {
        return None;
    }
    Some(match std::env::var(FRESH_CASE).unwrap().as_str() {
        "overworld" => Dim::Overworld,
        "nether" => Dim::Nether,
        other => panic!("unexpected borrowed callback case {other}"),
    })
}

pub(crate) fn fixture_game(
    output: Output,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) {
    if matches!(output, Output::Guest | Output::Mixed) {
        sunrise_gameplay::game::native_guest_turn_tests::with_guests(test);
    } else {
        with_game(test);
    }
}

pub(crate) fn eggs(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> u32 {
    lp.common
        .lv
        .bodies
        .items
        .iter()
        .filter(|(_, d)| d.stack.item.as_ref() == "minecraft:egg")
        .map(|(_, d)| d.stack.count)
        .sum()
}

/// The fixture mobs (ids 70..=73); the walk also ticks the eggs they lay.
pub(crate) fn is_fixture_mob(entity: u32) -> bool {
    (70..=73).contains(&entity)
}

pub(crate) fn tick_in_level(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> Result<()> {
    sunrise_sim::block_contact::in_level(
        sunrise_sim::parallel::TickThread::mint(),
        Some(lp.common.lv.dim().id()),
        || {
            game.tick_mobs(lp)?;
            // The level tick's `FlushEntityChanges` step: joins held during the walk are announced.
            game.native_joins_flush(lp, false, 0);
            Ok(())
        },
    )
}

pub(crate) fn prime_hook(
    mob: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    family: Family,
) {
    mob.invulnerable_time = 0;
    if matches!(family, Family::Knockback | Family::Totem) {
        // These hooks need the hit to pass LivingEntity.hurtServer's damageCooldownTime check.
        mob.invulnerable = 0;
    }
    match family {
        Family::Damage | Family::Shield | Family::Totem => {
            // Entity.baseTick deals an on-fire hit on the 20-tick boundary.
            base.fire_ticks = 20;
            if family == Family::Totem {
                // A previous totem leaves fire resistance and absorption. Start another lethal hit.
                mob.retain_effects(synced, |_| false);
                mob.absorption = 0.0;
                synced.set_health(0.5);
                mob.extra
                    .set_main_hand(Some("minecraft:totem_of_undying".into()));
            }
        }
        Family::Knockback => {
            mob.add_effect(
                synced,
                sunrise_level::brewing::effect("borrowed-panic:hit")
                    .unwrap()
                    .id,
                10,
                0,
            );
        }
        Family::Landing => {
            synced.set_no_ai(false);
            base.fall_distance = 6.0;
            base.flags
                .remove(sunrise_sim::store::base::BaseFlags::ON_GROUND);
        }
        Family::Movement => {
            // NoAI skips aiStep's travel; let a moving, grounded mob read its speed.
            synced.set_no_ai(false);
            base.flags
                .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
            mob.ai.speed = 0.2;
        }
        Family::Goal | Family::MountedGoal => {}
    }
}

pub(crate) fn fixture_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    family: Family,
    output: Output,
) -> EntityKey {
    let kind = game
        .res
        .mob_types()
        .get(match id {
            72 => "minecraft:zombie",
            73 => "minecraft:chicken",
            _ => match output {
                Output::Egg | Output::Reset => "minecraft:chicken",
                Output::Guest | Output::Mixed => "minecraft:slime",
                Output::Quiet | Output::Push => "minecraft:pig",
            },
        })
        .unwrap()
        .clone();
    let mut mob = Mob::new(kind, 0.0);
    let mut synced = MobSyncedWork::for_mob(&mob, Some(game.res.variants()));
    let mut position = Vec3::new(f64::from(id - 70), 80.0, 0.5);
    let mut velocity = Vec3::ZERO;
    let mut grounded = false;
    game.flush_unjoined_mob_parts(lp, id, &mut mob);
    synced.set_no_ai(true);
    if output == Output::Push && id == 70 {
        position.x = 1.2;
    }
    if family == Family::MountedGoal {
        synced.set_no_ai(false);
        grounded = true;
        // Collision on the vehicle's first tick must keep it grounded.
        velocity.y = -0.08;
        mob.ai.nav.speed_modifier = if id == 72 { 3.75 } else { 9.25 };
    }
    match id {
        71 => {
            mob.ai.last_hurt_by_player = 5;
            if matches!(output, Output::Egg | Output::Guest | Output::Push) {
                synced.set_no_ai(false);
                grounded = true;
            }
            match output {
                Output::Egg => mob.extra.egg_time = 1,
                // NoAI chickens still lay; keep the replacement's timer above zero on both ticks.
                Output::Reset => mob.extra.egg_time = 3,
                Output::Guest | Output::Mixed => {
                    sunrise_sim::mobs::cube::set_size(&mut mob, &mut synced, 2)
                }
                Output::Quiet | Output::Push => {}
            }
        }
        72 => {
            if family.is_goal() {
                synced.set_no_ai(false);
                assert!(mob.ai.goals.has("BorrowedProbe"));
            }
            if family == Family::Landing {
                position = Vec3::new(2.0, 80.1, 0.5);
                velocity = Vec3::new(0.0, -1.0, 0.0);
            }
        }
        73 => mob.extra.egg_time = 1,
        _ => {}
    }
    let mut base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        position,
        DEFAULT_MAX_AIR,
    );
    base.velocity = velocity;
    base.flags
        .set(sunrise_sim::store::base::BaseFlags::ON_GROUND, grounded);
    if id == 72 {
        prime_hook(&mut mob, &mut base, &mut synced, family);
    }
    let key = game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced);
    // 71 is admitted before 72 in every MountedGoal id list.
    if family == Family::MountedGoal && id == 72 {
        assert!(game.try_mount_mob(lp, 72, 71));
    }
    key
}

pub(crate) fn guest_health(game: &sunrise_gameplay::game::ServerGame<'_>) -> [f32; 2] {
    let guests = &game.server.lan.as_ref().unwrap().hub.guests;
    [0, 1].map(|at| {
        let record = game.server.players.get(guests[at].player).unwrap();
        record.body_view().body.health()
    })
}

pub(crate) fn run_output(test: &str, family: Family, output: Output) {
    if let Some(dim) = fresh_dimension(test, BOTH_LEVELS) {
        run_fixture(family, output, dim);
    }
}

#[allow(unused_imports)]
pub(crate) use crate::game::server_side::creatures_server::borrowed_panic_tests::run_fixture;

#[test]
#[ignore = "daily"]
fn damage() {
    run_output("damage", Family::Damage, Output::Quiet);
}
#[test]
#[ignore = "daily"]
fn shield() {
    run_output("shield", Family::Shield, Output::Quiet);
}
#[test]
#[ignore = "daily"]
fn totem() {
    run_output("totem", Family::Totem, Output::Quiet);
}
#[test]
#[ignore = "daily"]
fn movement() {
    run_output("movement", Family::Movement, Output::Quiet);
}
#[test]
#[ignore = "daily"]
fn knockback() {
    run_output("knockback", Family::Knockback, Output::Quiet);
}
#[test]
#[ignore = "daily"]
fn landing() {
    run_output("landing", Family::Landing, Output::Quiet);
}

#[test]
#[ignore = "daily"]
fn goal() {
    run_output("goal", Family::Goal, Output::Quiet);
}
#[test]
#[ignore = "daily"]
fn mounted_goal() {
    run_output("mounted_goal", Family::MountedGoal, Output::Quiet);
}

#[test]
#[ignore = "daily"]
fn retained_egg() {
    run_output("retained_egg", Family::Damage, Output::Egg);
}
#[test]
#[ignore = "daily"]
fn retained_guest() {
    run_output("retained_guest", Family::Damage, Output::Guest);
}
#[test]
#[ignore = "daily"]
fn retained_mixed_order() {
    run_output("retained_mixed_order", Family::Damage, Output::Mixed);
}
#[test]
#[ignore = "daily"]
fn retained_push() {
    run_output("retained_push", Family::Damage, Output::Push);
}
#[test]
#[ignore = "daily"]
fn retained_reset() {
    run_output("retained_reset", Family::Damage, Output::Reset);
}

#[derive(Default)]
pub(crate) struct ConsumerProbe {
    pub(in crate::game) calls: AtomicUsize,
    pub(in crate::game) eggs: Mutex<Vec<u32>>,
    pub(in crate::game) posts: Mutex<Vec<u32>>,
}

impl ConsumerProbe {
    pub(crate) fn assert_tick(
        &self,
        game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        egg_count: u32,
    ) {
        assert_eq!(self.calls.load(Ordering::SeqCst), 1);
        assert_eq!(std::mem::take(&mut *self.posts.lock().unwrap()), [71, 72]);
        assert_eq!(eggs(game, lp), egg_count);
        let joined: Vec<_> = lp
            .common
            .lv
            .bodies
            .items
            .iter()
            .filter(|(_, d)| d.stack.item.as_ref() == "minecraft:egg")
            .map(|(k, _)| lp.common.lv.store.base(k).unwrap().id.get())
            .collect();
        assert_eq!(joined.len(), egg_count as usize);
        assert!(
            joined
                .iter()
                .enumerate()
                .all(|(i, id)| !joined[..i].contains(id))
        );
        assert_eq!(
            *self.eggs.lock().unwrap(),
            joined,
            "healthy observer missed a joined egg"
        );
    }
}

pub(crate) struct Consumer {
    pub(crate) probe: Arc<ConsumerProbe>,
    pub(crate) panics: bool,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for Consumer {
    fn item_spawn(&self, _: &mut dyn mod_api::ServerHost, event: &mut mod_api::ItemSpawnEvent<'_>) {
        if event.item != "minecraft:egg" {
            return;
        }
        if self.panics {
            self.probe.calls.fetch_add(1, Ordering::SeqCst);
            panic!("real item consumer");
        }
        self.probe.eggs.lock().unwrap().push(event.entity);
    }

    fn entity_tick_post(
        &self,
        _: mod_api::HostSide<'_>,
        event: &mut mod_api::EntityTickPostEvent<'_>,
    ) {
        if self.panics && is_fixture_mob(event.entity) {
            self.probe.posts.lock().unwrap().push(event.entity);
        }
    }
}

#[allow(unused_imports)]
pub(crate) use crate::game::server_side::creatures_server::borrowed_panic_tests::with_consumer_game;

pub(crate) fn queue_egg(
    _game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    lp.lv.mob_outputs.append_owned(
        vec![MobEvent::LayEgg {
            mob: 71,
            at: [1.0, 80.0, 0.5],
            pitch: 1.0,
        }],
        Vec::new(),
    );
}

#[test]
#[ignore = "daily"]
fn retained_consumer_tail() {
    let Some(dim) = fresh_dimension("retained_consumer_tail", BOTH_LEVELS) else {
        return;
    };
    with_consumer_game(dim, |game, probe| {
        game.with_turn(|game, lp| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:chicken")
                .unwrap()
                .clone();
            let mut keys = Vec::new();
            for id in [71, 72] {
                let mut mob = Mob::new(kind.clone(), 0.0);
                mob.extra.egg_time = 1;
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, id as i32],
                    Vec3::new(f64::from(id - 70), 80.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                keys.push(game.admit_new_mob(lp, base, ColdBase::new(), mob));
            }
            tick_in_level(game, lp).unwrap();
            assert_panic_report("consumer", "item_spawn");
            probe.assert_tick(game, lp, 2);
            assert!(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .all(|(_, m)| m.extra.egg_time > 1)
            );

            // An ordinary tick neither loses nor replays either accepted egg.
            tick_in_level(game, lp).unwrap();
            probe.assert_tick(game, lp, 2);
            assert!(take_hook_panics().is_empty());

            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(keys[0])
                .unwrap()
                .extra
                .egg_time = 1;
            tick_in_level(game, lp).unwrap();
            probe.assert_tick(game, lp, 3);
            assert!(take_hook_panics().is_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn retained_conditional_context() {
    run_conditional("retained_conditional_context", false);
}

#[test]
#[ignore = "daily"]
fn retained_nested_tail() {
    run_conditional("retained_nested_tail", true);
}

pub(crate) fn run_conditional(test: &str, nested: bool) {
    let Some(dim) = fresh_dimension(test, &["overworld"]) else {
        return;
    };
    with_consumer_game(dim, |game, probe| {
        game.with_turn(|game, lp| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:chicken")
                .unwrap()
                .clone();
            let mut keys = Vec::new();
            for id in [71, 72] {
                let mob = Mob::new(kind.clone(), 0.0);
                let mut synced = MobSyncedWork::for_mob(&mob, Some(game.res.variants()));
                synced.set_no_ai(true);
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, id as i32],
                    Vec3::new(f64::from(id - 70), 80.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                keys.push(game.admit_new_mob_with_synced(lp, base, ColdBase::new(), mob, &synced));
            }
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            lp.common.lv.world.set(4, 80, 4, stone).unwrap();
            let conditional = || MobEvent::IfBroke {
                mob: 71,
                effects: vec![MobEvent::Jump { mob: 71 }],
                otherwise: vec![MobEvent::Jump { mob: 72 }],
            };
            let egg = MobEvent::LayEgg {
                mob: 71,
                at: [1.0, 80.0, 0.5],
                pitch: 1.0,
            };
            let mut events = vec![MobEvent::BreakBlock {
                pos: [4, 80, 4],
                drop: false,
                by: Some(71),
                breaker: None,
            }];
            if nested {
                lp.common.lv.world.set(4, 80, 3, stone).unwrap();
                events.push(MobEvent::IfBroke {
                    mob: 71,
                    effects: vec![
                        MobEvent::BreakBlock {
                            pos: [4, 80, 3],
                            drop: false,
                            by: Some(72),
                            breaker: None,
                        },
                        egg,
                        MobEvent::IfBroke {
                            mob: 72,
                            effects: vec![MobEvent::Jump { mob: 71 }],
                            otherwise: Vec::new(),
                        },
                    ],
                    otherwise: Vec::new(),
                });
            } else {
                events.extend([egg, conditional()]);
            }
            // The same frame keeps its completed breaks; a new batch does not inherit them.
            lp.lv.mob_outputs.append_owned(events, Vec::new());
            lp.lv
                .mob_outputs
                .append_owned(vec![conditional()], Vec::new());

            tick_in_level(game, lp).unwrap();
            assert_panic_report("consumer", "item_spawn");
            probe.assert_tick(game, lp, 1);
            assert_eq!(lp.common.lv.world.block(4, 80, 4), lp.common.lv.world.air);
            if nested {
                assert_eq!(lp.common.lv.world.block(4, 80, 3), lp.common.lv.world.air);
            }
            assert!(
                lp.common.lv.bodies.mobs.get(keys[0]).unwrap().ai.jumping,
                "same frame lost its completed break"
            );
            assert!(
                lp.common.lv.bodies.mobs.get(keys[1]).unwrap().ai.jumping,
                "fresh batch inherited an earlier break"
            );

            for (_, mob) in lp.common.lv.bodies.mobs.iter_mut() {
                mob.ai.jumping = false;
            }
            queue_egg(game, lp);
            tick_in_level(game, lp).unwrap();
            probe.assert_tick(game, lp, 2);
            assert!(
                lp.common.lv.bodies.mobs.iter().all(|(_, m)| !m.ai.jumping),
                "completed conditional replayed"
            );
            assert!(take_hook_panics().is_empty());
        });
    });
}

/// `living_breathe` with the owning host: a listener reads the mob's air and edits what it holds
/// through a transaction, and the game applies its answer to the air it had decided on, or
/// refuses when the listener changed that air and rolls the transactional edit back.
pub(crate) struct Breather {
    pub(crate) meddle: bool,
    pub(crate) seen_air: Arc<std::sync::Mutex<Vec<i32>>>,
}
#[mod_api::__subscriptions]
impl mod_api::Hooks for Breather {
    fn living_breathe(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::LivingBreatheEvent,
    ) {
        use mod_api::HostTransaction;
        if event.entity.id().get() != 72 {
            return;
        }
        let entity = event.entity.entity();
        self.seen_air
            .lock()
            .unwrap()
            .push(entity.air_supply(host).unwrap());
        let place = mod_api::ItemPlace::Equipment {
            entity: 72,
            slot: mod_api::EquipmentSlot::MainHand,
        };
        host.transaction(|host, tx| place.edit(host, tx, |stack| stack.set_damage(5)))
            .unwrap();
        if self.meddle {
            assert!(entity.set_air_supply(host, 50));
        }
        event.can_breathe = false;
        event.consume = 7;
    }
}

#[allow(unused_imports)]
pub(crate) use crate::game::server_side::creatures_server::borrowed_panic_tests::breathing_tick;

#[test]
#[ignore = "daily"]
fn a_mob_breathes_with_what_its_listener_answers_and_wrote() {
    // Vanilla would raise the 100 air by 4; the listener took 7 and damaged its sword.
    assert_eq!(breathing_tick(false), (vec![100], 93, 5));
}

#[test]
#[ignore = "daily"]
fn a_mob_whose_air_the_listener_changed_keeps_it_and_loses_the_transactional_writes() {
    // The decision read 100; the listener left 50, so the answer is refused rather than
    // recomputed (not 43, not 54), and the sword's edit is undone.
    assert_eq!(breathing_tick(true), (vec![100], 50, 0));
}

/// A listener that edits the mob's sword in a transaction and then panics in `living_breathe`
/// without touching `air`: under the unified failure rule, the panic is contained, the enclosing
/// transaction aborts (rolling back the sword edit and leaving air unchanged), and the listener is
/// disabled for `living_breathe` for the rest of the session so subsequent ticks run vanilla.
pub(crate) struct BreathPanic(pub(crate) Arc<AtomicUsize>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for BreathPanic {
    fn living_breathe(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::LivingBreatheEvent,
    ) {
        use mod_api::HostTransaction;
        if event.entity.id().get() != 72 {
            return;
        }
        self.0.fetch_add(1, Ordering::SeqCst);
        let place = mod_api::ItemPlace::Equipment {
            entity: 72,
            slot: mod_api::EquipmentSlot::MainHand,
        };
        host.transaction(|host, tx| place.edit(host, tx, |stack| stack.set_damage(5)))
            .unwrap();
        panic!("real breathing listener");
    }
}

#[test]
#[ignore = "daily"]
fn player_living_breathe_panic_rolls_back_transactional_writes() {
    struct PlayerBreathPanic {
        player: u128,
        calls: Arc<AtomicUsize>,
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for PlayerBreathPanic {
        fn living_breathe(
            &self,
            host: &mut dyn mod_api::ServerHost,
            _: &mut mod_api::LivingBreatheEvent,
        ) {
            use mod_api::HostTransaction;
            let place = mod_api::ItemPlace::PlayerHand {
                player: self.player,
                hand: mod_api::Hand::Main,
            };
            host.transaction(|host, tx| place.edit(host, tx, |stack| stack.set_damage(5)))
                .unwrap();
            assert_eq!(place.with_stack(host, |stack| stack.damage()), Some(5));
            self.calls.fetch_add(1, Ordering::SeqCst);
            panic!("player breathing listener");
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    sunrise_gameplay::game::native_guest_turn_tests::with_guests(|game| {
        game.with_turn(|game, lp| {
            game.as_player(lp, 12, |game, lp| {
                lp.common.pl.player.as_mut().unwrap().air = 100;
                lp.common.pl.selected = 0;
                lp.common.pl.inventory[0] = Some(sunrise_items::items::ItemStack::new(
                    "minecraft:iron_sword",
                    1,
                ));
                let step = sunrise_sim::breathing::AirStep {
                    air: 100,
                    max: 300,
                    vanilla: sunrise_sim::breathing::Breath {
                        can_breathe: true,
                        consume: 0,
                        refill: 4,
                    },
                    own: false,
                };
                mod_platform::testing::with_mods(
                    vec![mod_api::ModEntry::new(
                        "player-breath-panic",
                        Box::new(PlayerBreathPanic {
                            player: game.native_acting_player(lp).unwrap().uuid(),
                            calls: calls.clone(),
                        }),
                    )]
                    .into(),
                    || {
                        assert!(game.ask_player_breath(lp, step).is_none());
                        assert_eq!(calls.load(Ordering::SeqCst), 1);
                        assert_eq!(lp.common.pl.player.as_ref().unwrap().air, 100);
                        assert_eq!(lp.common.pl.inventory[0].as_ref().unwrap().damage, 0);
                        assert_eq!(
                            mod_api::__private::take_hook_panics(),
                            [mod_api::__private::HookPanicReport {
                                mod_id: "player-breath-panic",
                                hook: "living_breathe",
                            }]
                        );
                        // Second call skips the poisoned listener and accepts the vanilla breath.
                        assert_eq!(game.ask_player_breath(lp, step), Some(step.vanilla));
                        assert_eq!(calls.load(Ordering::SeqCst), 1);
                        assert_eq!(lp.common.pl.inventory[0].as_ref().unwrap().damage, 0);
                    },
                );
            })
            .unwrap();
        });
    });
}
