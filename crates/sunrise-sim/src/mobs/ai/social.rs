//! Despawning, ambient/eating/movement sounds, feeding, aging, breeding reactions, and neutral forgiveness.
use super::*;

/// `Mob.playAmbientSound` on demand: a spawn egg or a mob bucket just placed `m`.
pub fn ambient_sound(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    crate::mobs::entity_sounds::ambient(m, base, synced, w, events);
}
pub(in crate::mobs) fn play_ambient(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
    events: &mut Vec<MobEvent>,
) {
    if crate::mobs::axolotl::is_playing_dead(m) {
        return;
    }
    let sound = match m.species() {
        // Warden.getAmbientSound: by anger, silent while roaring or digging.
        Species::Warden => match crate::mobs::warden::ambient_sound(m) {
            Some(sound) => sound,
            None => return,
        },
        Species::Zombie | Species::Husk if m.is_baby() => m.kind.sounds[0],
        Species::Drowned if base.flags.contains(BaseFlags::IN_WATER) => {
            "entity.drowned.ambient_water"
        }
        // Nautilus/ZombieNautilus.getAmbientSound: by age, under water or on land.
        Species::Nautilus | Species::ZombieNautilus => crate::mobs::nautilus::sounds(m)[0],
        Species::Enderman if m.ai.target.is_some() => "entity.enderman.scream",
        // Wolf.isAngry reads the persistent anger timer, not the current target.
        Species::Wolf => {
            play_wolf_ambient(m, base, synced, w.variant_tables(), events);
            return;
        }
        Species::Pig | Species::Cow | Species::Chicken => {
            play_farm_ambient(m, base, synced, w.variant_tables(), events);
            return;
        }
        Species::Parrot => crate::mobs::parrot::ambient(m, w),
        // Cat.getAmbientSound: purr in love, purreow one time in four, else ambient (stray_ambient when wild).
        Species::Cat => {
            play_cat_ambient(m, base, synced, w.variant_tables(), events);
            return;
        }
        // Fox.getAmbientSound: a sleeping fox makes its sleep sound.
        Species::Fox if crate::mobs::fox::flag(m, crate::mobs::fox::SLEEPING) => "entity.fox.sleep",
        // Fox.playAmbientSound: the screech at volume 2. Anything else goes to Mob.playAmbientSound, which asks getAmbientSound again (a second draw).
        Species::Fox => {
            if crate::mobs::fox::awake_ambient(m, base, w) == crate::mobs::fox::SCREECH {
                let pitch = m.voice_pitch();
                let at = [base.position().x, base.position().y, base.position().z];
                events.push(MobEvent::Sound(crate::mobs::fox::SCREECH, at, 2.0, pitch));
                return;
            }
            crate::mobs::fox::awake_ambient(m, base, w)
        }
        // Turtle.getAmbientSound: the land ambient only on land and grown up, else silent.
        Species::Turtle
            if base.flags.contains(BaseFlags::IN_WATER)
                || !base.flags.contains(BaseFlags::ON_GROUND)
                || m.is_baby() =>
        {
            return;
        }
        Species::PolarBear if m.is_baby() => "entity.polar_bear.ambient_baby",
        // Turtle.getAmbientSound: only an adult on land makes a sound.
        Species::Turtle if turtle_ambient_silent(m, base) => return,
        Species::Dolphin if !base.flags.contains(BaseFlags::IN_WATER) => "entity.dolphin.ambient",
        Species::Guardian if !base.flags.contains(BaseFlags::IN_WATER) => {
            "entity.guardian.ambient_land"
        }
        Species::ElderGuardian if !base.flags.contains(BaseFlags::IN_WATER) => {
            "entity.elder_guardian.ambient_land"
        }
        Species::Axolotl if !base.flags.contains(BaseFlags::IN_WATER) => "entity.axolotl.idle_air",
        // Villager.getAmbientSound: silent while asleep, the trade sound while a player has its menu open.
        Species::Villager if crate::mobs::villager::sleeping(m) => return,
        Species::Villager if m.extra.flag2 => "entity.villager.trade",
        // WanderingTrader.getAmbientSound: only the trade branch, it never sleeps.
        Species::WanderingTrader if m.extra.flag2 => "entity.wandering_trader.trade",
        Species::Bat if m.extra.flag && m.random.next_int_bound(4).unwrap_or(1) != 0 => return,
        Species::Allay if m.extra.main_hand_id().is_some() => "entity.allay.ambient_with_item",
        // Strider.getAmbientSound: quiet while panicking or tempted.
        Species::Strider if m.ai.panicking || m.ai.goals.is_running("Tempt") => return,
        // HappyGhast: its own voice; `Mob::voice` plays it at the feet (`Entity.playSound`), never for a Silent ghast, at pitch 1.0.
        Species::HappyGhast => crate::mobs::happy_ghast::sounds(m)[0],
        // Sniffer.getAmbientSound.
        Species::Sniffer => match crate::mobs::sniffer::ambient(m) {
            Some(s) => s,
            None => return,
        },
        // Breeze.playAmbientSound: a local sound, nothing drawn.
        Species::Breeze => {
            if let Some(s) = crate::mobs::breeze::ambient(m, base) {
                let at = [base.position().x, base.position().y, base.position().z];
                events.push(MobEvent::LocalSound(s, at, 1.0, 1.0));
            }
            return;
        }
        // Creaking.getAmbientSound: silent while awake.
        Species::Creaking if m.extra.flag => return,
        // Shulker.playAmbientSound: silent while closed.
        Species::Shulker if m.extra.counter == 0 => return,
        Species::ZombifiedPiglin if m.ai.target.is_some() => "entity.zombified_piglin.angry",
        Species::Piglin => crate::mobs::piglin::piglin_ambient(m, base, synced, w),
        Species::Hoglin => crate::mobs::piglin::hoglin_ambient(m, synced, w),
        // Zoglin.getAmbientSound: with an attack target, the angry sound.
        Species::Zoglin if m.ai.target.is_some() => "entity.zoglin.angry",
        _ => crate::mobs::entity_sounds::voices(m, base, synced)[0],
    };
    let _ = w;
    if !sound.is_empty() {
        m.voice(base, synced, sound, events);
    }
}
/// `Turtle.getAmbientSound`: `entity.turtle.ambient_land` only when the turtle is out of water, on the ground and not a baby; otherwise `null` (silent).
pub(super) fn turtle_ambient_silent(m: &Mob, base: &EntityBase) -> bool {
    base.flags.contains(BaseFlags::IN_WATER)
        || !base.flags.contains(BaseFlags::ON_GROUND)
        || m.is_baby()
}
/// `Entity.checkDespawn` alone, for a mob outside the entity-ticking chunks. Returns false when the mob is gone.
pub fn despawn_check(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
) -> bool {
    if base.is_removed() || synced.pending_removal().is_some() {
        return false;
    }
    check_despawn(m, base, synced, w)
}
/// `Mob.requiresCustomPersistence` and its overrides: a passenger or a leashed mob, a raider in a raid, an enderman carrying a block, a tame nautilus, a sulfur cube holding a block or let out of a bucket, a fish or axolotl let out of a bucket and every tadpole (`AbstractFish`/`Axolotl`: `fromBucket()`). The spawn caps do not count these mobs either (`createState` in `spawn_cap.rs`).
pub fn requires_custom_persistence(
    id: u32,
    m: &Mob,
    synced: MobSyncedRef<'_>,
    rides: &dyn crate::mobs::MobRides,
) -> bool {
    crate::mobs::riders::keeps_alive(id, rides)
        || crate::mobs::aquatic::from_bucket(m, synced)
        || m.extra.leash.is_some()
        || crate::mobs::raider::state(m).is_some_and(|s| s.raid_id.is_some())
        || m.species() == Species::Enderman
            && synced
                .species()
                .and_then(|s| s.carried())
                .flatten()
                .is_some()
        || crate::mobs::nautilus::is_nautilus(m.species()) && m.extra.tame
        || m.species() == Species::SulfurCube
            && (crate::mobs::sulfur_cube::has_body(m) || m.extra.scratch[3] != 0)
}
/// Mob.checkDespawn, before the tick (players are the only despawn reference). Returns false when the mob is discarded.
pub(super) fn check_despawn(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    w: &MobWorld,
) -> bool {
    // A mannequin is a LivingEntity, which never despawns.
    if m.species() == Species::Mannequin {
        return true;
    }
    // `MobDespawnEvent` comes first in NeoForge's `Mob.checkDespawn`, so an answer other than `Default` skips vanilla's checks and their `nextInt(800)` draw.
    match std::mem::take(&mut m.despawn) {
        mod_api::Despawn::Allow => return false,
        mod_api::Despawn::Deny => return true,
        _ => {}
    }
    check_despawn_at(
        m,
        base,
        synced,
        w.rides,
        w.difficulty.effective == 0.0,
        w.nearest_player,
    )
}
/// Distance, peaceful, and idle-timeout portion of `Mob.checkDespawn`.
pub(super) fn check_despawn_at(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    rides: &dyn crate::mobs::MobRides,
    peaceful: bool,
    nearest_player: Option<Vec3>,
) -> bool {
    // Mob.checkDespawn discards disallowed types even when persistent or NoAI.
    if peaceful && !m.kind.allowed_in_peaceful() {
        return false;
    }
    // WitherBoss.checkDespawn: outside Peaceful discard it only clears noActionTime (no distance or nextInt(800)).
    if m.species() == Species::Wither {
        m.ai.no_action_time = 0;
        return true;
    }
    let Some(p) = nearest_player else {
        return true;
    };
    let d = m.distance_sqr(base, p);
    let persistent = m.persistent || requires_custom_persistence(base.id.get(), m, synced, rides);
    // removeWhenFarAway: animals, villagers, golems, patrols and raiders, zombie villagers being cured and ridden mobs stay, bar the two felines.
    let feline_goes = feline_removed_when_far(
        m.species(),
        m.extra.tame || synced.species().and_then(|s| s.trusting()).unwrap_or(false),
        base.tick_count,
    );
    let removable = !(never_removed_when_far(m.species())
        || crate::mobs::aquatic::named_keeps_it(m, synced)
        || m.kind.category == "creature" && m.kind.flags.animal && !m.extra.jockey && !feline_goes
        || crate::mobs::raider::keeps_alive(m, d)
        || crate::mobs::zombie_villager::keeps_alive(m)
        || crate::mobs::riders::keeps_alive(base.id.get(), rides));
    // MobCategory.getDespawnDistance / getNoDespawnDistance
    let despawn = if m.kind.category == "water_ambient" {
        64.0
    } else {
        128.0
    };
    if !persistent && d > despawn * despawn && removable {
        return false;
    }
    if !persistent
        && m.ai.no_action_time > 600
        && m.random.next_int_bound(800).unwrap_or(1) == 0
        && d > 32.0 * 32.0
        && removable
    {
        return false;
    }
    if d < 32.0 * 32.0 {
        m.ai.no_action_time = 0;
    }
    true
}
/// `Cat.removeWhenFarAway` and `Ocelot.removeWhenFarAway`: an untamed cat or an untrusting ocelot is removed once it is older than 2400 ticks. That is `Entity.tickCount`, not `AgeableMob.age`, which only counts a baby up to adulthood. `Animal.removeWhenFarAway` keeps every other animal.
pub(super) fn feline_removed_when_far(s: Species, tamed: bool, ticks: u32) -> bool {
    matches!(s, Species::Cat | Species::Ocelot) && !tamed && ticks > 2400
}
/// The types whose `removeWhenFarAway` is always false (`Villager`, `WanderingTrader`, `AbstractGolem`: iron, snow and copper golems and shulkers; `Allay`, `Warden`).
pub(super) fn never_removed_when_far(s: Species) -> bool {
    NEVER_REMOVED_WHEN_FAR.contains(&s)
}
pub(super) const NEVER_REMOVED_WHEN_FAR: [Species; 8] = [
    Species::Villager,
    Species::WanderingTrader,
    Species::IronGolem,
    Species::SnowGolem,
    Species::CopperGolem,
    Species::Shulker,
    Species::Allay,
    Species::Warden,
];
/// The ambient, hurt and death sounds of species that pick them by state (`getHurtSound` / `getDeathSound` overrides); the type's otherwise. `Goat.getAmbientSound`, `Goat.getHurtSound`, and `Goat.getDeathSound` select the screaming voices from the goat's saved flag.
pub(in crate::mobs) fn inherited_voice_sounds(
    m: &Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
) -> [&'static str; 3] {
    match m.species() {
        Species::Goat
            if synced
                .species()
                .and_then(|s| s.screaming())
                .unwrap_or(false) =>
        {
            [
                "entity.goat.screaming.ambient",
                "entity.goat.screaming.hurt",
                "entity.goat.screaming.death",
            ]
        }
        Species::Nautilus | Species::ZombieNautilus => crate::mobs::nautilus::sounds(m),
        Species::SulfurCube => crate::mobs::sulfur_cube::sounds(m),
        Species::Armadillo => crate::mobs::armadillo::sounds(m),
        // HappyGhast.getHurtSound and getDeathSound: the ghastling's by age.
        Species::HappyGhast => crate::mobs::happy_ghast::sounds(m),
        // Panda.getAmbientSound.
        Species::Panda => {
            let ambient = if crate::mobs::panda::is_aggressive(m) {
                "entity.panda.aggressive_ambient"
            } else if crate::mobs::panda::is_worried(m) {
                "entity.panda.worried_ambient"
            } else {
                m.kind.sounds[0]
            };
            [ambient, m.kind.sounds[1], m.kind.sounds[2]]
        }
        // Horse.getAmbientSound, getHurtSound and getDeathSound by age.
        Species::Horse if m.is_baby() => [
            "entity.baby_horse.ambient",
            "entity.baby_horse.hurt",
            "entity.baby_horse.death",
        ],
        // Drowned, Guardian and ElderGuardian: the hurt and death sounds by water or land.
        Species::Drowned if base.flags.contains(BaseFlags::IN_WATER) => [
            "entity.drowned.ambient_water",
            "entity.drowned.hurt_water",
            "entity.drowned.death_water",
        ],
        Species::Guardian if !base.flags.contains(BaseFlags::IN_WATER) => [
            m.kind.sounds[0],
            "entity.guardian.hurt_land",
            "entity.guardian.death_land",
        ],
        Species::ElderGuardian if !base.flags.contains(BaseFlags::IN_WATER) => [
            m.kind.sounds[0],
            "entity.elder_guardian.hurt_land",
            "entity.elder_guardian.death_land",
        ],
        // Slime and MagmaCube.getHurtSound and getDeathSound: tiny ones.
        Species::Slime if m.extra.size <= 1 => [
            m.kind.sounds[0],
            "entity.slime.hurt_small",
            "entity.slime.death_small",
        ],
        Species::MagmaCube if m.extra.size <= 1 => [
            m.kind.sounds[0],
            "entity.magma_cube.hurt_small",
            "entity.magma_cube.death_small",
        ],
        // Shulker.getHurtSound: a closed shell.
        Species::Shulker if m.extra.counter == 0 => [
            m.kind.sounds[0],
            "entity.shulker.hurt_closed",
            m.kind.sounds[2],
        ],
        // Creaking.getHurtSound: bound to a heart it sways, unbound it hands the blow to `Monster.getHurtSound`. `Monster`'s own sounds are the hostile pair, which the giant keeps too.
        Species::Creaking => [
            m.kind.sounds[0],
            if crate::mobs::creaking::heart_bound(m) {
                "entity.creaking.sway"
            } else {
                "entity.hostile.hurt"
            },
            m.kind.sounds[2],
        ],
        Species::Giant => [
            m.kind.sounds[0],
            "entity.hostile.hurt",
            "entity.hostile.death",
        ],
        // Turtle.getHurtSound and getDeathSound by age.
        Species::Turtle if m.is_baby() => [
            m.kind.sounds[0],
            "entity.turtle.hurt_baby",
            "entity.turtle.death_baby",
        ],
        // SkeletonHorse.getAmbientSound: its own under water.
        Species::SkeletonHorse if m.fluids.eye_in_water => [
            "entity.skeleton_horse.ambient_water",
            m.kind.sounds[1],
            m.kind.sounds[2],
        ],
        _ => m.kind.sounds,
    }
}
/// `Wolf.getSoundSet`: resolves `kind` (`ambient`, `death`, `growl`, `hurt`, `pant`, `whine`, `step`) from the world's `minecraft:wolf_sound_variant` table.
pub(in crate::mobs) fn wolf_sound<'a>(
    m: &Mob,
    synced: MobSyncedRef<'_>,
    variants: Option<&'a crate::mobs::variants::VariantTables>,
    kind: &str,
) -> Option<&'a str> {
    let variants = variants?;
    let r = synced.species()?.wolf_sound_variant()?;
    variants.wolf_sound.get(r)?.sound(m.is_baby(), kind)
}
/// `Pig.getSoundSet`: resolves `kind` (`ambient`, `hurt`, `death`, `step`, `eat`) from the world's `minecraft:pig_sound_variant` table.
pub(in crate::mobs) fn pig_sound<'a>(
    m: &Mob,
    synced: MobSyncedRef<'_>,
    variants: Option<&'a crate::mobs::variants::VariantTables>,
    kind: &str,
) -> Option<&'a str> {
    let variants = variants?;
    let r = synced.species()?.pig_sound_variant()?;
    variants.pig_sound.get(r)?.sound(m.is_baby(), kind)
}
/// `Cow.getSoundSet`: resolves `kind` (`ambient`, `hurt`, `death`, `step`) from the world's `minecraft:cow_sound_variant` table.
pub(in crate::mobs) fn cow_sound<'a>(
    _m: &Mob,
    synced: MobSyncedRef<'_>,
    variants: Option<&'a crate::mobs::variants::VariantTables>,
    kind: &str,
) -> Option<&'a str> {
    let variants = variants?;
    let r = synced.species()?.cow_sound_variant()?;
    variants.cow_sound.get(r)?.sound(kind)
}
/// `Chicken.getSoundSet`: resolves `kind` (`ambient`, `hurt`, `death`, `step`) from the world's `minecraft:chicken_sound_variant` table.
pub(in crate::mobs) fn chicken_sound<'a>(
    m: &Mob,
    synced: MobSyncedRef<'_>,
    variants: Option<&'a crate::mobs::variants::VariantTables>,
    kind: &str,
) -> Option<&'a str> {
    let variants = variants?;
    let r = synced.species()?.chicken_sound_variant()?;
    variants.chicken_sound.get(r)?.sound(m.is_baby(), kind)
}
/// `Pig`/`Cow`/`Chicken.getSoundSet` for `kind` (`ambient`, `hurt`, `death`): the sound variant every such mob holds in its synced slot.
pub(in crate::mobs) fn farm_sound<'a>(
    m: &Mob,
    synced: MobSyncedRef<'_>,
    variants: Option<&'a crate::mobs::variants::VariantTables>,
    kind: &str,
) -> Option<&'a str> {
    match m.species() {
        Species::Pig => pig_sound(m, synced, variants, kind),
        Species::Cow => cow_sound(m, synced, variants, kind),
        Species::Chicken => chicken_sound(m, synced, variants, kind),
        _ => None,
    }
}
/// `Pig`/`Cow`/`Chicken.getAmbientSound` + `Mob.playAmbientSound` over the world's sound-variant tables.
pub(in crate::mobs) fn play_farm_ambient(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    variants: Option<&crate::mobs::variants::VariantTables>,
    events: &mut Vec<MobEvent>,
) {
    if let Some(sound) = farm_sound(m, synced, variants, "ambient") {
        m.voice_id(base, synced, sound, events);
    }
}
/// `Wolf.getAmbientSound` + `Mob.playAmbientSound` over the world's sound-variant table.
pub(in crate::mobs) fn play_wolf_ambient(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    variants: Option<&crate::mobs::variants::VariantTables>,
    events: &mut Vec<MobEvent>,
) {
    let kind = if crate::mobs::tame::angry(m) {
        "growl"
    } else if m.random.next_int_bound(3).unwrap_or(1) == 0 {
        if m.extra.tame && synced.health() < 20.0 {
            "whine"
        } else {
            "pant"
        }
    } else {
        "ambient"
    };
    if let Some(sound) = wolf_sound(m, synced, variants, kind) {
        m.voice_id(base, synced, sound, events);
    }
}
/// `Cat.getSoundSet`: resolves `kind` (`ambient`, `stray_ambient`, `hiss`, `hurt`, `death`, `eat`, `beg_for_food`, `purr`, `purreow`) from the world's `minecraft:cat_sound_variant` table.
pub fn cat_sound<'a>(
    m: &Mob,
    synced: MobSyncedRef<'_>,
    variants: Option<&'a crate::mobs::variants::VariantTables>,
    kind: &str,
) -> Option<&'a str> {
    let variants = variants?;
    let r = synced.species()?.cat_sound_variant()?;
    variants.cat_sound.get(r)?.sound(m.is_baby(), kind)
}
/// `Cat.getAmbientSound` + `Mob.playAmbientSound` over the world's sound-variant table.
pub(in crate::mobs) fn play_cat_ambient(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    variants: Option<&crate::mobs::variants::VariantTables>,
    events: &mut Vec<MobEvent>,
) {
    let kind = if m.extra.tame {
        if m.extra.in_love > 0 {
            "purr"
        } else if m.random.next_int_bound(4).unwrap_or(1) == 0 {
            "purreow"
        } else {
            "ambient"
        }
    } else {
        "stray_ambient"
    };
    if let Some(sound) = cat_sound(m, synced, variants, kind) {
        m.voice_id(base, synced, sound, events);
    }
}
/// `Animal.mobInteract` with its food in hand: an adult that can fall in love does, a baby grows up by a tenth, and either plays its eating sound (`Strider.mobInteract` plays its own afterwards). `None` when the animal does not take the food; otherwise the sound to play, if any.
pub fn feed_animal(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    level: &mut impl RandomSource,
    love_cause: Option<[i32; 4]>,
) -> Option<Option<(&'static str, f32, f32)>> {
    let sound = feed_animal_with_variants(m, base, synced, level, love_cause, None)?;
    Some(sound.and_then(|(s, v, p)| match s {
        std::borrow::Cow::Borrowed(s) => Some((s, v, p)),
        std::borrow::Cow::Owned(_) => None,
    }))
}
/// [`feed_animal`] resolving registry-backed sound variants against `variants`.
pub fn feed_animal_with_variants(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    level: &mut impl RandomSource,
    love_cause: Option<[i32; 4]>,
    variants: Option<&crate::mobs::variants::VariantTables>,
) -> Option<Option<(std::borrow::Cow<'static, str>, f32, f32)>> {
    // Armadillo.mobInteract: a ball takes no food.
    if crate::mobs::armadillo::scared(m) {
        return None;
    }
    if !takes_food(m, synced.read()) {
        return None;
    }
    if m.extra.age == 0 {
        m.extra.in_love = 600;
        m.extra.love_player = true;
        // Animal.setInLove: the player who fed it, for a fox baby to trust.
        m.extra.love_cause = love_cause;
    } else {
        // AgeableMob.ageUp(getSpeedUpSecondsWhenFeeding(-age), true): a tenth.
        let secs = ((-m.extra.age / 20) as f32 * 0.1) as i32;
        age_up(m, base, synced, secs, true);
    }
    let mut sound = eating_sound_with_variants(m, synced.read(), level, variants);
    if m.species() == Species::Strider && !synced.silent() {
        let pitch = 1.0 + (m.random.next_float() - m.random.next_float()) * 0.2;
        sound = Some((std::borrow::Cow::Borrowed("entity.strider.eat"), 1.0, pitch));
    }
    Some(sound)
}
/// `AgeableMob.canAgeUp`: a baby that no age lock holds back. `SkeletonHorse.canAgeUp` and `ZombieHorse.canAgeUp` are `false`: an undead foal never grows.
pub fn can_age_up(m: &Mob, synced: MobSyncedRef<'_>) -> bool {
    m.is_baby()
        && !synced.age_locked()
        && !matches!(m.species(), Species::SkeletonHorse | Species::ZombieHorse)
}
/// `AgeableMob.canUseGoldenDandelion`: a golden dandelion in hand, a baby whose particle timer has run out, and a type outside `#minecraft:cannot_be_age_locked`.
pub fn can_use_golden_dandelion(
    item: &str,
    baby: bool,
    cooldown: i32,
    cannot_be_age_locked: bool,
) -> bool {
    item == "minecraft:golden_dandelion" && baby && cooldown == 0 && !cannot_be_age_locked
}
/// `AgeableMob.setAgeLockedData`: a golden dandelion flips the lock, puts the age back to a baby's starting age (`getBabyStartAge`) and starts the particle timer (40 ticks).
pub fn set_age_locked_data(m: &mut Mob, base: &mut EntityBase, synced: &mut MobSyncedWork) {
    synced.set_age_locked(!synced.age_locked());
    let start = crate::mobs::finalize::baby_start_age(m.species());
    crate::mobs::finalize::set_age(m, base, synced, start, None);
    m.extra.age_lock_particle_timer = 40;
}
/// `AgeableMob.makeAgeLockedParticle`: while the golden dandelion's timer runs, every other tick one pause (locked) or reset (unlocked) growth particle rises above the mob (`sendParticles`, so the players are sent it).
pub fn make_age_locked_particle(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    events: &mut Vec<MobEvent>,
) {
    if m.extra.age_lock_particle_timer <= 0 {
        return;
    }
    if m.extra.age_lock_particle_timer % 2 == 0 {
        let locked = synced.age_locked();
        let (w, h) = (f64::from(m.width()), f64::from(m.height()));
        let r = &mut m.random;
        // getRandomX(1.0), getRandomY(0.2) + getBbHeight() + 0.2F or 0, getRandomZ(1.0).
        let x = base.position().x + w * (2.0 * r.next_double() - 1.0);
        let y = base.position().y
            + h * ((2.0 * r.next_double() - 1.0) * 0.2)
            + h
            + if locked { f64::from(0.2_f32) } else { 0.0 };
        let z = base.position().z + w * (2.0 * r.next_double() - 1.0);
        events.push(MobEvent::LevelParticles {
            kind: if locked {
                "pause_mob_growth"
            } else {
                "reset_mob_growth"
            },
            at: [x, y, z],
            spread: [0.0; 3],
            speed: 0.0,
            count: 1,
        });
    }
    m.extra.age_lock_particle_timer -= 1;
}
/// `AgeableMob.ageUp(seconds, forced)`: both writes go through `setAge`, whose crossing is where a species' `ageBoundaryReached` runs (a goat's and a hoglin's attack damage, a sulfur cube's size); a field write skipped it.
pub fn age_up(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    seconds: i32,
    forced: bool,
) {
    let age = m.extra.age;
    let grown = (age + seconds * 20).min(0);
    crate::mobs::finalize::set_age(m, base, synced, grown, None);
    if forced {
        m.extra.forced_age += grown - age;
        if m.extra.forced_age_timer == 0 {
            m.extra.forced_age_timer = 40;
        }
    }
    if m.extra.age == 0 {
        let forced_age = m.extra.forced_age;
        crate::mobs::finalize::set_age(m, base, synced, forced_age, None);
    }
}
/// `Animal.playEatingSound` (empty) and its overrides, as (sound, volume, pitch); `level` is the level's random. Pigs and cats play their sound variant's set.
pub fn eating_sound(
    m: &mut Mob,
    synced: MobSyncedRef<'_>,
    level: &mut impl RandomSource,
) -> Option<(&'static str, f32, f32)> {
    let (s, v, p) = eating_sound_with_variants(m, synced, level, None)?;
    match s {
        std::borrow::Cow::Borrowed(s) => Some((s, v, p)),
        std::borrow::Cow::Owned(_) => None,
    }
}
/// [`eating_sound`] resolving registry-backed sound variants against `variants`.
pub fn eating_sound_with_variants(
    m: &mut Mob,
    synced: MobSyncedRef<'_>,
    level: &mut impl RandomSource,
    variants: Option<&crate::mobs::variants::VariantTables>,
) -> Option<(std::borrow::Cow<'static, str>, f32, f32)> {
    use std::borrow::Cow;
    // Mth.randomBetween(level.getRandom(), 0.8, 1.2).
    let mut between = || level.next_float() * 0.4 + 0.8;
    let (sound, volume, pitch, entity_sound) = match m.species() {
        // makeSound: getSoundVolume, getVoicePitch.
        Species::Armadillo | Species::Pig | Species::SulfurCube => {
            let sound: Cow<'static, str> = match m.species() {
                Species::Armadillo => Cow::Borrowed("entity.armadillo.eat"),
                Species::Pig => pig_sound(m, synced, variants, "eat")
                    .map(|s| Cow::Owned(s.to_owned()))
                    .unwrap_or(Cow::Borrowed("entity.pig.eat")),
                _ => Cow::Borrowed("entity.small_sulfur_cube.eat"),
            };
            let pitch = m.voice_pitch();
            (sound, sound_volume(m), pitch, true)
        }
        // playSound(sound, 1, 1).
        Species::Cat => {
            let sound = Cow::Owned(cat_sound(m, synced, variants, "eat")?.to_owned());
            (sound, 1.0, 1.0, true)
        }
        Species::Fox => (Cow::Borrowed("entity.fox.eat"), 1.0, 1.0, true),
        // level().playSound(null, this, sound, NEUTRAL, volume, pitch).
        Species::Frog => (Cow::Borrowed("entity.frog.eat"), 2.0, 1.0, false),
        Species::Goat
            if synced
                .species()
                .and_then(|s| s.screaming())
                .unwrap_or(false) =>
        {
            (
                Cow::Borrowed("entity.goat.screaming.eat"),
                1.0,
                between(),
                false,
            )
        }
        Species::Goat => (Cow::Borrowed("entity.goat.eat"), 1.0, between(), false),
        Species::Sniffer => (Cow::Borrowed("entity.sniffer.eat"), 1.0, between(), false),
        _ => return None,
    };
    // Entity.playSound is skipped for a silent entity.
    if entity_sound && synced.silent() {
        return None;
    }
    Some((sound, volume, pitch))
}
/// Whether `playEatingSound` binds the sound to the animal: the frog's, the goat's and the sniffer's are `level().playSound(null, this, ..., NEUTRAL, ...)`, the others `Entity.playSound` at its position.
pub fn eating_sound_is_bound(species: Species) -> bool {
    EATING_SOUND_BOUND.contains(&species)
}
/// `LivingEntity.getSoundVolume`: a content type's declared `sounds.volume`, else its template's.
pub fn sound_volume(m: &Mob) -> f32 {
    if let Some(volume) = m.kind.sound_overrides.volume {
        return volume;
    }
    match m.species() {
        Species::Ghast => 5.0,
        Species::HappyGhast => crate::mobs::happy_ghast::volume(m),
        Species::Warden => 4.0,
        Species::Slime | Species::MagmaCube | Species::SulfurCube => {
            0.4 * m.extra.size.max(1) as f32
        }
        Species::Bat => 0.1,
        Species::Squid
        | Species::GlowSquid
        | Species::Cow
        | Species::Mooshroom
        | Species::Bee
        | Species::Allay
        | Species::Wolf => 0.4,
        s if crate::mobs::equine::is_equine(s) => 0.8,
        _ => 1.0,
    }
}
/// PathfinderMob.getWalkTargetValue (Animal and Monster overrides).
pub fn walk_target_value(m: &Mob, base: &EntityBase, w: &MobWorld, p: [i32; 3]) -> f32 {
    let light = || w.brightness(p[0], p[1], p[2]) - 0.5;
    // Guardian.getWalkTargetValue: water first.
    if family(m.species()) == Family::Guardian && w.fluid(p[0], p[1], p[2]) == Fluid::Water {
        return 10.0 + light();
    }
    // HappyGhast.getWalkTargetValue: open air, best just above the ground.
    if m.species() == Species::HappyGhast {
        let air = |y: i32| w.facts.is_air(w.world.block(p[0], y, p[2]));
        return if !air(p[1]) {
            0.0
        } else if air(p[1] - 1) && !air(p[1] - 2) {
            10.0
        } else {
            5.0
        };
    }
    if m.species() == Species::Strider {
        return crate::mobs::strider::walk_target_value(m, base, w, p);
    }
    if m.species() == Species::Turtle {
        return crate::mobs::turtle::walk_target_value(m, w, p, light());
    }
    // Hoglin.getWalkTargetValue: nowhere near a repellent, crimson nylium best.
    if m.species() == Species::Hoglin {
        let near = m.extra.repellent.is_some_and(|r| {
            let d = |i: usize| i64::from(r[i] - p[i]);
            d(0) * d(0) + d(1) * d(1) + d(2) * d(2) < 64
        });
        return if near {
            -1.0
        } else if w.block_name(p[0], p[1] - 1, p[2]) == "minecraft:crimson_nylium" {
            10.0
        } else {
            0.0
        };
    }
    // Bee.getWalkTargetValue: any air block.
    if m.species() == Species::Bee {
        return if w.facts.is_air(w.world.block(p[0], p[1], p[2])) {
            10.0
        } else {
            0.0
        };
    }
    // AbstractNautilus, Axolotl and Creaking.getWalkTargetValue: everywhere alike.
    if UNIFORM_WALK_TARGETS.contains(&m.species()) {
        return 0.0;
    }
    // Silverfish.getWalkTargetValue: a block sitting on an infested host is the best place to walk to, so it goes back into the stone.
    if m.species() == Species::Silverfish
        && crate::mobs::hostile::is_infested_host(w.block_name(p[0], p[1] - 1, p[2]))
    {
        return 10.0;
    }
    // Enderman.getWalkTargetValue, Pillager's and Warden's: every position scores the same, so their strolls pick one of the ten at random.
    if UNIFORM_STROLLERS.contains(&m.species()) {
        return 0.0;
    }
    if m.hostile() && !LIGHT_BLIND_HOSTILES.contains(&m.species()) {
        return -light();
    }
    // MushroomCow.getWalkTargetValue replaces Animal's: mycelium is the best ground and any other is scored by the light, grass or not.
    if m.species() == Species::Mooshroom {
        return if w.block_name(p[0], p[1] - 1, p[2]) == "minecraft:mycelium" {
            10.0
        } else {
            light()
        };
    }
    if m.kind.flags.animal {
        if w.block_name(p[0], p[1] - 1, p[2]) == "minecraft:grass_block" {
            return 10.0;
        }
        return light();
    }
    0.0
}
/// Species damage filters (LivingEntity.hurtServer overrides).
pub fn accepts_damage(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    source: &Damage,
    _amount: f32,
    attack: &crate::health::Attack,
    tags: &TagGeneration,
) -> bool {
    match m.species() {
        Species::Breeze => crate::mobs::breeze::accepts_damage(m, base, source),
        Species::Allay => !attack
            .player_uuid
            .is_some_and(|uuid| crate::mobs::allay::is_liked_player(m, source.attacker, uuid)),
        Species::Wither => crate::mobs::wither::accepts(m, base, synced, source, attack, tags),
        Species::Warden => crate::mobs::warden::accepts_damage(m, source, tags),
        Species::Shulker => crate::mobs::shulker::accepts(m, source, attack),
        // Bat.hurtServer: a hit wakes it.
        Species::Bat => {
            crate::mobs::bat::hurt(m);
            true
        }
        Species::Bee => {
            crate::mobs::bee::hurt(m);
            true
        }
        // Wolf.hurtServer, Parrot.hurtServer: a hit it isn't invulnerable to stands it up before LivingEntity.hurtServer, even one the hurt frames then turn away.
        Species::Wolf | Species::Parrot => {
            crate::mobs::tame::stand_when_hurt(m);
            true
        }
        // Panda.hurtServer: up first, whatever the damage.
        Species::Panda => {
            crate::mobs::panda::hurt(m);
            true
        }
        Species::Silverfish => {
            crate::mobs::hostile::silverfish_hurt(m, source);
            true
        }
        Species::Enderman => crate::mobs::enderman::on_damage(m, source, tags),
        Species::WitherSkeleton | Species::Blaze | Species::MagmaCube | Species::Strider
            if source.has(DamageTypeTag::IsFire, tags) =>
        {
            false
        }
        _ => true,
    }
}
/// Reactions after taking damage (sounds, anger).
pub fn after_hurt(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: MobSyncedRef<'_>,
    rides: &dyn crate::mobs::MobRides,
    source: &Damage,
    tags: &TagGeneration,
) {
    match m.species() {
        Species::Armadillo => {
            crate::mobs::armadillo::after_hurt(m, base, synced, rides, source, tags)
        }
        Species::Nautilus | Species::ZombieNautilus => crate::mobs::nautilus::after_hurt(m, source),
        Species::Zombie
        | Species::Husk
        | Species::Drowned
        | Species::ZombieVillager
        | Species::ZombifiedPiglin => crate::mobs::undead::after_hurt(m, base, source),
        // PiglinAi.wasHurtBy: drop what is being admired, no admiring for a while after a player's hit, and anger.
        Species::Piglin if source.attacker == Some(Who::Player) => {
            crate::mobs::piglin::stop_admiring(m, base);
            m.extra.egg_time = 400;
            crate::mobs::piglin::set_angry_at(m, 600);
        }
        _ => {}
    }
}
/// Mob.ate: `gameEvent(GameEvent.EAT)`, then (Sheep.ate) the wool grows back and a baby grows.
pub fn ate(
    m: &mut Mob,
    base: &mut EntityBase,
    synced: &mut MobSyncedWork,
    events: &mut Vec<MobEvent>,
) {
    events.push(MobEvent::GameEvent {
        event: "minecraft:eat",
        at: [base.position().x, base.position().y, base.position().z],
        source: base.id.get(),
        state: sunrise_world::registry::BlockStateId(0),
    });
    if m.species() == Species::Sheep {
        if let Some(species) = synced.species_mut() {
            species.set_sheared(false);
        }
        // Sheep.ate: only a baby `canAgeUp` (no age lock holds it) grows.
        if can_age_up(m, synced.read()) {
            // AgeableMob.ageUp(60)
            age_up(m, base, synced, 60, false);
        }
    }
}
/// `NeutralMob.playerDied` for a mob that is neutral: the anger at the player who died ends. The caller checks `forgive_dead_players`.
pub fn forgives_dead_player(m: &Mob) -> bool {
    match m.species() {
        Species::Bee => crate::mobs::bee::get(m).and_then(|bee| bee.angry_at) == Some(Who::Player),
        Species::PolarBear => m.extra.flag2,
        Species::Enderman | Species::ZombifiedPiglin => m.ai.target == Some(Who::Player),
        _ => m.extra.angry_at == Some(Who::Player),
    }
}

/// Apply forgiveness after the caller has dispatched the target change. Anger bookkeeping still occurs if a listener cancels the target change.
pub fn forgive_dead_player_with_change(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
    change: crate::mobs::TargetChange,
) {
    if !forgives_dead_player(m) {
        return;
    }
    let previous = m.ai.target;
    forgive_dead_player(m, base);
    match change {
        crate::mobs::TargetChange::Keep => m.ai.target = previous,
        crate::mobs::TargetChange::Set(target) => m.set_target(base, synced, target),
    }
}

pub fn forgive_dead_player(m: &mut Mob, base: &EntityBase) {
    match m.species() {
        Species::Bee => crate::mobs::bee::forgive_dead_player(m, base),
        Species::PolarBear => crate::mobs::polar_bear::forgive_dead_player(m, base),
        // The enderman's and zombified piglin's persistent anger is the target they hold (the stare goal, the hurt-by path): vanilla's `NeutralMob.playerDied` ends it through `stopBeingAngry` when it is the player who died, the last hurt by with it.
        Species::Enderman | Species::ZombifiedPiglin => {
            if m.ai.target == Some(Who::Player) {
                m.ai.forget_hurt_by(base.tick_count as i32);
                m.ai.target = None;
            }
        }
        // The iron golem keeps its anger's target as a wolf does (`tame::update_persistent_anger`): `playerDied` ends the anger at that player whether or not it is the golem's target now.
        _ => crate::mobs::tame::forgive_dead_player(m, base),
    }
}
/// `Entity.getMovementEmission` is not NONE: only a shulker moves without emitting anything at all, neither events nor sounds.
pub fn emits_movement(m: &Mob) -> bool {
    !matches!(m.species(), Species::Shulker)
}
/// `Entity.getMovementEmission` includes sounds (`MovementEmission.ALL`): a silverfish, an endermite, a bat, a squid and a glow squid, a guardian, an elder guardian and a breeze answer `EVENTS`, which keeps their footfalls and swim strokes quiet while `Entity.vibrationAndSoundEffectsFromBlock` still sends the step game event. Every other type is `ALL`.
pub fn movement_sounds(m: &Mob) -> bool {
    !EVENTS_ONLY_MOVERS.contains(&m.species())
}
pub(super) const EVENTS_ONLY_MOVERS: [Species; 8] = [
    Species::Silverfish,
    Species::Endermite,
    Species::Bat,
    Species::Squid,
    Species::GlowSquid,
    Species::Guardian,
    Species::ElderGuardian,
    Species::Breeze,
];
/// `getSwimSound`. A skeleton horse's own override counts the steps it takes through the water, so it needs the mob, not just its species.
pub fn swim_sound(m: &mut Mob, base: &EntityBase, ridden: bool) -> &'static str {
    if m.species() == Species::SkeletonHorse {
        return crate::mobs::equine::skeleton_horse_swim_sound(m, base, ridden);
    }
    match m.species() {
        Species::Drowned => "entity.drowned.swim",
        Species::Axolotl => "entity.axolotl.swim",
        Species::Dolphin => "entity.dolphin.swim",
        Species::Cod
        | Species::Salmon
        | Species::TropicalFish
        | Species::Pufferfish
        | Species::Tadpole => "entity.fish.swim",
        Species::Nautilus if m.is_baby() => "entity.baby_nautilus.swim",
        Species::Nautilus => "entity.nautilus.swim",
        Species::ZombieNautilus => "entity.zombie_nautilus.swim",
        Species::Turtle => "entity.turtle.swim",
        // Monster.getSwimSound, and Hoglin's own override of it.
        s if s == Species::Hoglin || is_monster(s) => "entity.hostile.swim",
        _ => "entity.generic.swim",
    }
}
