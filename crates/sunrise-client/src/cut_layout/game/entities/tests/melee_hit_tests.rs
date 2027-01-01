//! `Player.attack`'s admission of a hit (`baseDamage > 0.0F || magicBoost > 0.0F`), the
//! attacker's `ATTACK_KNOCKBACK` in `LivingEntity.getKnockback`, and a creative player's
//! blow through `Entity.isInvulnerableToBase`'s `!source.isCreativePlayer()`.
use crate::game::load_resources;
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::Options;
use sunrise_gameplay_common::game::Progress;
use sunrise_items::items::ItemStack;
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::store::key::EntityKey;

/// A world with one player standing at (0.5, 64, 0.5) and nothing else.
fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
    creative: bool,
) -> sunrise_gameplay::game::ServerGame<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
    let res = &*resources.insert(loaded.resources);
    let mut game = sunrise_gameplay::game::ServerGame::new(
        res,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
        lp.common
            .pl
            .player
            .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
        lp.common.pl.creative = creative;
        lp.common.pl.mode = if creative {
            sunrise_command::args::GameMode::Creative
        } else {
            sunrise_command::args::GameMode::Survival
        };
        // A full attack charge (`getAttackStrengthScale(0.5)` = 1).
        lp.pl.attack_ticks = 20;
        game.build_registries();
        game.set_allow_commands(true);
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    });
    game
}

/// A base value of an attribute of the player, as `/attribute ... base set` writes it.
fn set_base(player: &mut PlayerMotion, name: &str, value: f64) {
    let key = player.attributes.key(name).expect("attribute key");
    let handle = player
        .attributes
        .get_instance(Some(key))
        .unwrap()
        .expect("attribute instance");
    player
        .attributes
        .edit(&handle, |v, observer| v.set_base_value(value, observer))
        .unwrap();
}

/// A pig at (0.5, 64, 2.5), 2 blocks south of the player, with `extra` NBT.
fn summon_pig(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    extra: &str,
) {
    assert!(game.run_command(lp, &format!(
        "summon minecraft:pig 0.5 64.0 2.5 {{NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b{extra}}}"
    )));
    assert_eq!(
        lp.common.lv.bodies.mobs.iter().len(),
        1,
        "the pig was summoned"
    );
}

/// The key of the one mob in this level.
fn mob_key(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> EntityKey {
    lp.common
        .lv
        .bodies
        .mobs
        .iter()
        .map(|(key, _)| key)
        .next()
        .unwrap()
}

/// Look at the center of the first mob, as the attack fixture does.
fn aim_at_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    let key = mob_key(lp);
    let center = lp
        .common
        .lv
        .bodies
        .mobs
        .get(key)
        .unwrap()
        .center(lp.common.lv.store.base(key).unwrap());
    let eye = game.eye_position(&lp.common).expect("player");
    let (dx, dy, dz) = (center.x - eye[0], center.y - eye[1], center.z - eye[2]);
    lp.common.pl.yaw = (-dx).atan2(dz).to_degrees() as f32;
    lp.common.pl.pitch = (-dy).atan2((dx * dx + dz * dz).sqrt()).to_degrees() as f32;
}

/// `/attribute @s minecraft:attack_damage base set 0`: `Player.attack` computes no damage,
/// so `baseDamage > 0.0F || magicBoost > 0.0F` is false and the whole hurt tail is skipped:
/// no hurt (so no anger and no hurt sound), no `causeExtraKnockback`, no
/// `damageStatsAndHearts`, no `setLastHurtMob` and no `causeFoodExhaustion`. `Player.onAttack`
/// still starts the attack strength again.
#[test]
#[ignore = "daily"]
fn a_hit_that_deals_no_damage_has_no_knockback_anger_or_exhaustion() {
    let mut resources = None;
    let mut game = game(&mut resources, false);
    game.with_turn(|game, lp| {
        summon_pig(game, lp, "");
        set_base(
            lp.common.pl.player.as_mut().unwrap(),
            "minecraft:attack_damage",
            0.0,
        );
        aim_at_mob(game, lp);
        assert!(game.attack(lp), "the attack reached the pig");
        let key = mob_key(lp);
        let pig = lp.common.lv.bodies.mobs.get(key).unwrap();
        let velocity = lp.common.lv.store.base(key).unwrap().velocity;
        assert_eq!(
            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                .unwrap()
                .health(),
            10.0,
            "the pig took no damage"
        );
        assert_eq!(
            (velocity.x, velocity.z),
            (0.0, 0.0),
            "the pig was knocked back by a hit that deals no damage"
        );
        assert_eq!(pig.last_hurt, 0.0, "the hit started a hurt cooldown");
        assert_eq!(pig.invulnerable, 0, "the hit started a hurt cooldown");
        assert_eq!(pig.ai.last_hurt_by_player, 0, "the pig was angered");
        assert!(
            lp.common
                .pl
                .player
                .as_ref()
                .unwrap()
                .health
                .last_hurt_mob
                .is_none(),
            "setLastHurtMob ran for a hit that dealt no damage"
        );
        let player = lp.common.pl.player.as_ref().unwrap();
        assert_eq!(
            player.health.food.exhaustion, 0.0,
            "causeFoodExhaustion(0.1F) ran for a hit that dealt no damage"
        );
        assert_eq!(
            lp.pl.attack_ticks, 0,
            "Player.onAttack did not start the attack strength again"
        );
    });
}

/// `LivingEntity.getKnockback` halves the attacker's `ATTACK_KNOCKBACK` attribute:
/// `causeExtraKnockback` adds it on top of the 0.4 `dealDefaultKnockback` already applied,
/// halving what the default left.
#[test]
#[ignore = "daily"]
fn the_melee_knockback_scales_with_the_attackers_attack_knockback() {
    let mut resources = None;
    let mut game = game(&mut resources, false);
    game.with_turn(|game, lp| {
        summon_pig(game, lp, "");
        // A held item, so `getKnockback` runs `EnchantmentHelper.modifyKnockback` over the
        // attribute value (no Knockback enchantment: it returns that value unchanged).
        let selected = lp.common.pl.selected;
        lp.common.pl.inventory[selected] = Some(ItemStack::new("minecraft:wooden_shovel", 1));
        aim_at_mob(game, lp);
        // A fully charged hit at 0 ATTACK_KNOCKBACK: only the hit's own 0.4 knockback.
        assert!(game.attack(lp), "the attack reached the pig");
        let plain = lp.common.lv.store.base(mob_key(lp)).unwrap().velocity.z;
        assert!(
            (plain - 0.4).abs() < 1e-6,
            "a plain hit's knockback: {plain}, expected 0.4"
        );
        // `/attribute @s minecraft:attack_knockback base set 5`: getKnockback is 5 / 2, and
        // causeExtraKnockback halves the 0.4 the hit left before adding it.
        set_base(
            lp.common.pl.player.as_mut().unwrap(),
            "minecraft:attack_knockback",
            5.0,
        );
        let key = mob_key(lp);
        let mut base = *lp.common.lv.store.base(key).unwrap();
        base.velocity = Vec3::ZERO;
        game.commit_base(lp, key, &base);
        let pig = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
        pig.invulnerable = 0;
        pig.last_hurt = 0.0;
        lp.pl.attack_ticks = 20;
        assert!(game.attack(lp), "the second attack reached the pig");
        let boosted = lp.common.lv.store.base(mob_key(lp)).unwrap().velocity.z;
        assert!(
            (boosted - 2.7).abs() < 1e-6,
            "the knockback of ATTACK_KNOCKBACK 5: {boosted}, expected 2.7"
        );
    });
}

/// `Entity.isInvulnerableToBase`: `Invulnerable` refuses a hit unless the source bypasses
/// it or `source.isCreativePlayer()` — a creative player's melee still damages the mob.
#[test]
#[ignore = "daily"]
fn a_creative_player_hurts_an_invulnerable_mob() {
    let mut resources = None;
    let mut game = game(&mut resources, false);
    game.with_turn(|game, lp| {
        summon_pig(game, lp, ",Invulnerable:1b");
        let key = mob_key(lp);
        assert!(
            lp.common
                .lv
                .store
                .base(key)
                .unwrap()
                .flags
                .contains(sunrise_sim::store::base::BaseFlags::INVULNERABLE),
            "the pig is Invulnerable"
        );
        aim_at_mob(game, lp);
        assert!(game.attack(lp), "the attack reached the pig");
        assert_eq!(
            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                .unwrap()
                .health(),
            10.0,
            "a survival player's hit on an Invulnerable pig"
        );
        // The same hit from a creative player: `source.isCreativePlayer()`.
        lp.common.pl.creative = true;
        lp.common.pl.mode = sunrise_command::args::GameMode::Creative;
        lp.pl.attack_ticks = 20;
        assert!(game.attack(lp), "the second attack reached the pig");
        assert_eq!(
            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                .unwrap()
                .health(),
            9.0,
            "a creative player's hit on an Invulnerable pig"
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
