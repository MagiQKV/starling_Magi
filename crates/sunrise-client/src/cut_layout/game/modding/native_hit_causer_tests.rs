//! A hit's listener reads its causing entity (`DamageSource.getEntity`) at the damage sites
//! beyond melee: a projectile's shooter, an explosion's igniter, the wearer of Thorns, a
//! pufferfish stinging a mob inside its own tick, a firework's shooter, an evoker for its fangs,
//! a wither for its skull, a trident's thrower, a wind charge's owner, and a parked guest, read
//! from its hub record with its own attachments, also when it hurts the player in place and when
//! a lethal hit's Post waits for the death. A victim that caused its own hit is read as the
//! victim.
use super::native_entity_refs::tests::{
    bind_local_player, prepare_entity_ticking_neighborhood, run_fresh_cases, with_game,
};
use mod_api::{
    AttachmentDescriptor, AttachmentKey, EntityId, Flow, HitHost, Holder, Hooks,
    LivingDamagePostEvent, LivingIncomingDamageEvent, LivingView,
};
use std::sync::{Arc, Mutex};
use sunrise_command::args::GameMode;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::server_side::native_living_refs::tests::summon_mob;
use sunrise_sim::mobs::{Damage, DamageKind, Who};
use sunrise_sim::motion::PlayerMotion;
use sunrise_sim::projectiles::{Hit, Projectile, ProjectileKind};
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;

/// The probe's attachment, set to different values on the players.
const MARK: AttachmentDescriptor<i32> = AttachmentDescriptor::new("probe:mark", || -1);

/// What a listener read of a hit's causing entity: its id, health and the probe's attachment on
/// its holder.
#[derive(Clone, Debug, PartialEq)]
struct Causer {
    id: u32,
    health: Option<f32>,
    mark: Option<i32>,
}

/// One hook call: which, the hit entity, the causing id its source names, the causer it read,
/// and the victim's id.
#[derive(Clone, Debug)]
struct Seen {
    hook: &'static str,
    entity: i32,
    source_causing: i32,
    source_direct: i32,
    causing: Option<Causer>,
    victim: Option<u32>,
    /// The incoming event's `weapon` and `causing_weapon` item ids.
    weapons: (Option<String>, Option<String>),
}

struct Probe {
    seen: Arc<Mutex<Vec<Seen>>>,
    mark: Arc<Mutex<Option<AttachmentKey<i32>>>>,
}

impl Probe {
    fn seen(
        &self,
        hook: &'static str,
        entity: i32,
        source: &mod_api::HurtSource<'_>,
        level: &mut dyn HitHost,
        weapons: (Option<String>, Option<String>),
    ) {
        let mark = self
            .mark
            .lock()
            .unwrap()
            .clone()
            .expect("probe:mark registered");
        let read = |view: LivingView<'_>| (view.id().get(), view.health(), view.holder());
        let causing = level.causing().map(read);
        let victim = level.victim().map(|view| view.id().get());
        let causing = causing.map(|(id, health, holder)| Causer {
            id,
            health,
            mark: holder
                .and_then(|holder| {
                    mark.get_existing_in(level, holder, |value| value.copied())
                        .ok()
                })
                .flatten(),
        });
        self.seen.lock().unwrap().push(Seen {
            hook,
            entity,
            source_causing: source.causing,
            source_direct: source.direct,
            causing,
            victim,
            weapons,
        });
    }
}

#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        *self.mark.lock().unwrap() = Some(r.register_attachment_type(MARK).unwrap());
    }
    fn living_incoming_damage(
        &self,
        level: &mut dyn HitHost,
        event: &mut LivingIncomingDamageEvent<'_>,
    ) -> Flow {
        let item = |stack: Option<&mod_api::ItemStackView<'_>>| {
            stack.and_then(|s| mod_api::__private::item_key_id(s.item()).map(str::to_owned))
        };
        let weapons = (item(event.weapon), item(event.causing_weapon));
        self.seen("incoming", event.entity, event.source, level, weapons);
        Flow::Continue
    }
    fn living_damage_post(&self, level: &mut dyn HitHost, event: &mut LivingDamagePostEvent<'_>) {
        self.seen(
            "post",
            event.entity,
            event.source,
            level,
            Default::default(),
        );
    }
}

/// The calls `hook` made on `victim`, taken out of the probe's record.
fn calls(seen: &Mutex<Vec<Seen>>, hook: &str, victim: u32) -> Vec<Seen> {
    let seen = std::mem::take(&mut *seen.lock().unwrap());
    let calls: Vec<_> = seen
        .into_iter()
        .filter(|s| s.hook == hook && s.entity == victim as i32)
        .collect();
    assert!(!calls.is_empty(), "no {hook} on {victim}");
    calls
}

/// Each `living_incoming_damage` on `victim` names `causer` and read it with this health and mark.
fn assert_caused(
    seen: &Mutex<Vec<Seen>>,
    victim: u32,
    causer: u32,
    health: f32,
    mark: Option<i32>,
) {
    for hit in calls(seen, "incoming", victim) {
        assert_eq!(hit.source_causing, causer as i32, "{hit:?}");
        let expected = Causer {
            id: causer,
            health: Some(health),
            mark,
        };
        assert_eq!(hit.causing, Some(expected), "{hit:?}");
    }
}

fn with_probe(
    test: impl FnOnce(
        &mut sunrise_gameplay::game::ServerGame<'_>,
        &mut sunrise_gameplay::game::server_side::ServerTurn,
        &Mutex<Vec<Seen>>,
        &AttachmentKey<i32>,
    ),
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mark = Arc::new(Mutex::new(None));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "probe",
        Box::new(Probe {
            seen: seen.clone(),
            mark: mark.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let mark = mark.lock().unwrap().clone().expect("probe:mark registered");
                let body = PlayerMotion::new(game.motion, Vec3::new(40.0, 70.0, 40.0));
                game.hold_console_body(lp, Box::new(body));
                bind_local_player(game, lp, 7, 7);
                game.set_game_mode(lp, GameMode::Survival);
                test(game, lp, &seen, &mark);
            });
        })
    });
}

fn with_guest_probe(
    test: impl FnOnce(
        &mut sunrise_gameplay::game::ServerGame<'_>,
        &mut sunrise_gameplay::game::server_side::ServerTurn,
        &Mutex<Vec<Seen>>,
        &AttachmentKey<i32>,
    ),
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mark = Arc::new(Mutex::new(None));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "probe",
        Box::new(Probe {
            seen: seen.clone(),
            mark: mark.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        super::native_guest_turn_tests::with_guests(|game| {
            let mark = mark.lock().unwrap().clone().expect("probe:mark registered");
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |guest| {
                    guest.loaded = true;
                    guest.load_timeout = 0;
                })
                .unwrap();
            game.with_turn(|game, lp| test(game, lp, &seen, &mark));
        })
    });
}

/// A blast centred on `at`, whose causing entity is `owner` (a player when `player`).
fn blast(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    at: [f64; 3],
    owner: u32,
    player: bool,
    guest: Option<u32>,
) {
    lp.pl.combat.0.blast_owner = Some((owner, sunrise_game_data::text::Text::literal("owner")));
    lp.pl.combat.0.blast_owner_player = player;
    lp.pl.combat.0.blast_guest = guest;
    game.server_explode(
        lp,
        at,
        3.0,
        sunrise_gameplay::game::server_side::explosion::BlockInteraction::Keep,
        false,
    )
    .unwrap();
    lp.pl.combat.0.blast_owner = None;
    lp.pl.combat.0.blast_owner_player = false;
    lp.pl.combat.0.blast_guest = None;
}

/// A projectile of `kind` owned by `owner`, at the origin.
fn shot(kind: ProjectileKind, owner: Who) -> Projectile {
    Projectile::new(kind, Vec3::new(0.5, 70.0, 0.5), Some(owner))
}

/// Admits `p` as a live projectile, returning its key and id.
fn admit_shot(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    p: &Projectile,
) -> (sunrise_sim::store::key::EntityKey, u32) {
    game.add_projectile(
        lp,
        p.clone(),
        Vec3::new(0.0, 0.0, 0.0),
        sunrise_sim::save::Constructed::from_random(sunrise_core::random::EntityRandom::own(
            sunrise_core::random::LegacyRandom::new(0),
        )),
    )
    .expect("the projectile is admitted")
}

/// The live entity `id` names in this level.
fn entity_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn mob_at(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Vec3 {
    let key = entity_key(lp, id).unwrap();
    lp.common.lv.store.base(key).unwrap().position()
}

fn move_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    to: Vec3,
) {
    let entity = game.entity(lp, id).unwrap();
    entity
        .set_pos(
            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
            [to.x, to.y, to.z],
        )
        .unwrap();
}

fn projectile(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
) {
    let shooter = summon_mob(game, lp, "minecraft:skeleton", "{NoAI:1b}");
    let pig = summon_mob(game, lp, "minecraft:pig", "{NoAI:1b}");
    let arrow = shot(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        Who::Mob(shooter),
    );
    let (_, shot_id) = admit_shot(game, lp, &arrow);
    let mut damage = Damage::of(DamageKind::Arrow);
    damage.attacker = Some(Who::Mob(shooter));
    damage.from = Some([0.5, 70.0, 0.5]);
    assert!(game.damage_projectile_with_weapon(lp, shot_id, &arrow, pig, 2.0, damage, None));
    assert_caused(seen, pig, shooter, 20.0, None);
}

fn explosion(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
) {
    let creeper = summon_mob(game, lp, "minecraft:creeper", "{NoAI:1b}");
    let pig = summon_mob(game, lp, "minecraft:pig", "{NoAI:1b}");
    // The creeper stands out of the blast; the pig in it.
    move_mob(game, lp, creeper, Vec3::new(30.5, 70.0, 0.5));
    blast(game, lp, [1.5, 70.0, 0.5], creeper, false, None);
    assert_caused(seen, pig, creeper, 20.0, None);
}

fn thorns(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
    mark: &AttachmentKey<i32>,
) {
    let zombie = summon_mob(game, lp, "minecraft:zombie", "{NoAI:1b}");
    let mut chest = sunrise_items::items::ItemStack::new("minecraft:diamond_chestplate", 1);
    chest.data_mut().enchantments = vec![("minecraft:thorns".into(), 255)];
    lp.common.pl.armor[1] = Some(chest);
    mark.set(
        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
        Holder::Player(7),
        9,
    )
    .unwrap();
    game.thorns(lp, zombie);
    assert_caused(seen, zombie, 7, 20.0, Some(9));
}

fn sting(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
) {
    // A server level whose chunks around the origin are loaded, so the mob tick runs there.
    game.options.dedicated = Some(Vec::new());
    for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
        let mut chunk = sunrise_level::chunk::Chunk::empty(x, z);
        chunk.lit = true;
        lp.common.lv.world.chunks.insert((x, z), Arc::new(chunk));
    }
    lp.common.pl.player.as_mut().unwrap().position = Vec3::new(3.5, 70.0, 3.5);
    let fish = summon_mob(game, lp, "minecraft:pufferfish", "{NoAI:1b}");
    let cow = summon_mob(game, lp, "minecraft:cow", "{NoAI:1b}");
    let fish_key = entity_key(lp, fish).unwrap();
    lp.common
        .lv
        .bodies
        .mobs
        .get_mut(fish_key)
        .unwrap()
        .extra
        .size = 2;
    game.level_data.game_time += 1;
    game.tick_mobs(lp).unwrap();
    assert_caused(seen, cow, fish, 3.0, None);
}

fn firework(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
) {
    let shooter = summon_mob(game, lp, "minecraft:skeleton", "{NoAI:1b}");
    let pig = summon_mob(game, lp, "minecraft:pig", "{NoAI:1b}");
    game.rocket_hurt_mobs(
        lp,
        &[(pig, 5.0)],
        950,
        Some(Who::Mob(shooter)),
        [0.5, 70.0, 0.5],
    );
    assert_caused(seen, pig, shooter, 20.0, None);
}

fn fangs(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
) {
    let evoker = summon_mob(game, lp, "minecraft:evoker", "{NoAI:1b}");
    let pig = summon_mob(game, lp, "minecraft:pig", "{NoAI:1b}");
    move_mob(game, lp, evoker, Vec3::new(30.5, 70.0, 0.5));
    let at = mob_at(game, lp, pig);
    game.add_fangs(lp, [at.x, at.y, at.z], 0.0, 0, evoker);
    for _ in 0..30 {
        game.tick_fangs_now(lp).unwrap();
        if !seen.lock().unwrap().is_empty() {
            break;
        }
    }
    assert_caused(seen, pig, evoker, 24.0, None);
}

fn skull(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
) {
    let wither = summon_mob(game, lp, "minecraft:wither", "{NoAI:1b}");
    let pig = summon_mob(game, lp, "minecraft:pig", "{NoAI:1b}");
    move_mob(game, lp, wither, Vec3::new(30.5, 70.0, 0.5));
    let at = mob_at(game, lp, pig);
    let p = shot(
        ProjectileKind::WitherSkull { dangerous: false },
        Who::Mob(wither),
    );
    let (key, _) = admit_shot(game, lp, &p);
    let hit = Hit::Entity {
        who: Who::Mob(pig),
        at,
    };
    game.wither_skull_hit(lp, key, &p, hit, [at.x, at.y, at.z])
        .unwrap();
    assert_caused(seen, pig, wither, 300.0, None);
}

fn wind(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
) {
    let owner = summon_mob(game, lp, "minecraft:zombie", "{NoAI:1b}");
    let pig = summon_mob(game, lp, "minecraft:pig", "{NoAI:1b}");
    move_mob(game, lp, owner, Vec3::new(30.5, 70.0, 0.5));
    let at = mob_at(game, lp, pig);
    let p = shot(ProjectileKind::WindCharge, Who::Mob(owner));
    let (key, _) = admit_shot(game, lp, &p);
    game.wind_charge_hit(
        lp,
        key,
        &p,
        Hit::Entity {
            who: Who::Mob(pig),
            at,
        },
    )
    .unwrap();
    assert_caused(seen, pig, owner, 20.0, None);
}

fn trident(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
    mark: &AttachmentKey<i32>,
) {
    use sunrise_level::chunk::Chunk;
    game.options.dedicated = Some(Vec::new());
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    lp.common
        .lv
        .block_ticks
        .add_empty_chunk(sunrise_core::position::ChunkPos::new(0, 0))
        .unwrap();
    game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command(lp, "forceload add 0 0"));
    lp.common.pl.player.as_mut().unwrap().position = Vec3::new(0.5, 64.0, 8.5);
    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
    let mob = sunrise_sim::mobs::Mob::new(kind, 0.0);
    let base = EntityBase::new(
        EntityId::new(72).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, 72],
        Vec3::new(3.0, 64.0, 0.5),
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob);
    let at = Vec3::new(0.5, 64.5, 0.5);
    let mut t = sunrise_sim::thrown_trident::ThrownTrident::remote(at, 0.0, 0.0);
    t.owner = 7;
    t.set_owner_uuid(Some(sunrise_sim::lan::playerdata::uuid_ints(7)));
    t.left_owner = true;
    let kind = mod_api::__private::resolved_entity_type_key("minecraft:trident").unwrap();
    let mut base = EntityBase::new(
        EntityId::new(71).unwrap(),
        kind,
        [0, 0, 0, 71],
        at,
        DEFAULT_MAX_AIR,
    );
    base.velocity = Vec3::new(4.0, 0.0, 0.0);
    let bounds = t.bounds_at(at);
    let key = sunrise_gameplay::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        sunrise_sim::store::entity_store::FamilyBody::for_kind(kind),
        &[],
        true,
        move |bodies, key| {
            bodies.tridents.insert(key, t);
        },
    )
    .expect("the trident is admitted");
    mark.set(
        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
        Holder::Player(7),
        9,
    )
    .unwrap();
    game.tick_trident_body(lp, key).unwrap();
    assert_caused(seen, 72, 7, 20.0, Some(9));
}

/// A guest's blast going off while the guest is parked: its record is the causer, as the
/// `LivingRef` reads answer for it then, with its own attachment map.
fn guest(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
    mark: &AttachmentKey<i32>,
) {
    let pig = summon_mob(game, lp, "minecraft:pig", "{NoAI:1b}");
    assert!(game.server.players.actor_conn() != Some(12));
    mark.set(
        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
        Holder::Player(12),
        5,
    )
    .unwrap();
    let living = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();
    assert_eq!(
        living.health(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }),
        Some(20.0)
    );
    blast(game, lp, [1.5, 70.0, 0.5], 12, true, Some(12));
    assert_caused(seen, pig, 12, 20.0, Some(5));
}

/// A parked guest's blast hurting the player in place (another guest, in its turn): the causer
/// is the parked guest's record, read with its own map, not the player in place's.
fn guest_player(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
    mark: &AttachmentKey<i32>,
) {
    mark.set(
        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
        Holder::Player(12),
        5,
    )
    .unwrap();
    game.as_player(lp, 13, |g, lp| {
        g.set_game_mode(lp, GameMode::Creative);
        g.set_game_mode(lp, GameMode::Survival);
        mark.set(
            &mut sunrise_gameplay::game::server_side::ServerAt { g, lp },
            Holder::Player(13),
            9,
        )
        .unwrap();
        let at = lp.common.pl.player.as_ref().unwrap().position;
        blast(g, lp, [at.x, at.y, at.z], 12, true, Some(12));
    })
    .unwrap();
    assert_caused(seen, 13, 12, 20.0, Some(5));
}

/// A parked guest's blast killing a pig: the Post waits for the death, and lends the guest
/// again from its record.
fn guest_post(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
    mark: &AttachmentKey<i32>,
) {
    let pig = summon_mob(game, lp, "minecraft:pig", "{NoAI:1b}");
    let pig_key = entity_key(lp, pig).unwrap();
    game.with_mob_synced(lp, pig_key, |w| w.set_health(0.5));
    mark.set(
        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
        Holder::Player(12),
        5,
    )
    .unwrap();
    blast(game, lp, [1.5, 70.0, 0.5], 12, true, Some(12));
    let posts = calls(seen, "post", pig);
    assert_eq!(posts.len(), 1, "{posts:?}");
    let expected = Causer {
        id: 12,
        health: Some(20.0),
        mark: Some(5),
    };
    assert_eq!(posts[0].source_causing, 12);
    assert_eq!(posts[0].causing, Some(expected));
}

/// The player's own blast hurting the player: the source names the victim, which the listener
/// reads through `victim()`; `causing()` lends nothing more.
fn self_caused(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
) {
    let at = lp.common.pl.player.as_ref().unwrap().position;
    blast(game, lp, [at.x, at.y, at.z], 7, true, None);
    for hit in calls(seen, "incoming", 7) {
        assert_eq!(hit.source_causing, 7, "{hit:?}");
        assert_eq!(hit.causing, None, "{hit:?}");
        assert_eq!(hit.victim, Some(7), "{hit:?}");
    }
}

/// What a `/damage` hit's probe must have read.
struct Expect<'a> {
    victim: u32,
    causer: u32,
    direct: u32,
    /// The direct entity's weapon (`getWeaponItem`); not asserted where the engine has none to lend.
    weapon: Option<Option<&'a str>>,
    causing_weapon: Option<&'a str>,
}

/// Runs `command` and checks every hook it fired on `expect.victim` read `expect`'s causer.
fn damage_command(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
    command: &str,
    expect: Expect<'_>,
) {
    seen.lock().unwrap().clear();
    assert!(game.run_command(lp, command), "{command}");
    let mut hooks = std::mem::take(&mut *seen.lock().unwrap());
    hooks.retain(|hit| hit.entity == expect.victim as i32);
    for name in ["incoming", "post"] {
        let hit = hooks
            .iter()
            .find(|hit| hit.hook == name)
            .unwrap_or_else(|| panic!("no {name} for {command}"));
        assert_eq!(
            (hit.source_causing, hit.source_direct),
            (expect.causer as i32, expect.direct as i32),
            "{command}: {hit:?}"
        );
        let causer = Causer {
            id: expect.causer,
            health: Some(20.0),
            mark: None,
        };
        assert_eq!(hit.causing, Some(causer), "{command}: {hit:?}");
    }
    let (weapon, causing_weapon) = &hooks[0].weapons;
    if let Some(expected) = expect.weapon {
        assert_eq!(weapon.as_deref(), expected, "{command}");
    }
    assert_eq!(
        causing_weapon.as_deref(),
        expect.causing_weapon,
        "{command}"
    );
}

/// `/damage ... by <entity> [from <cause>]`: `causing()` and `causing_weapon` are the cause's,
/// the source keeps both entities, and a lethal hit's deferred Post reads the causer too.
fn command(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
) {
    game.build_registries();
    game.set_allow_commands(true);
    prepare_entity_ticking_neighborhood(game, lp, sunrise_core::position::ChunkPos::new(0, 0));
    let spawn = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                 lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                 kind: &str,
                 tag: &str| {
        summon_mob(game, lp, kind, &format!("{{NoAI:1b,Tags:[\"{tag}\"]}}"))
    };
    let zombie = spawn(game, lp, "minecraft:zombie", "zed");
    let armed = spawn(game, lp, "minecraft:zombie", "armed");
    let cow = spawn(game, lp, "minecraft:cow", "direct");
    let plain = spawn(game, lp, "minecraft:pig", "plain");
    let split = spawn(game, lp, "minecraft:pig", "split");
    let armed_split = spawn(game, lp, "minecraft:pig", "armed_split");
    let by_player = spawn(game, lp, "minecraft:pig", "by_player");
    let from_player = spawn(game, lp, "minecraft:pig", "from_player");
    let lethal = spawn(game, lp, "minecraft:pig", "lethal");
    for command in [
        "item replace entity @e[tag=zed] weapon.mainhand with iron_sword",
        "item replace entity @e[tag=armed] weapon.mainhand with golden_sword",
        "item replace entity @s weapon.mainhand with diamond_sword",
    ] {
        assert!(game.run_command(lp, command), "{command}");
    }
    let mut hit =
        |command: &str, expect: Expect<'_>| damage_command(game, lp, seen, command, expect);
    hit(
        "damage @e[tag=plain,limit=1] 2 minecraft:mob_attack by @e[tag=zed,limit=1]",
        Expect {
            victim: plain,
            causer: zombie,
            direct: zombie,
            weapon: Some(Some("minecraft:iron_sword")),
            causing_weapon: Some("minecraft:iron_sword"),
        },
    );
    hit(
        "damage @e[tag=split,limit=1] 2 minecraft:generic by @e[tag=direct,limit=1] from @e[tag=zed,limit=1]",
        Expect {
            victim: split,
            causer: zombie,
            direct: cow,
            weapon: Some(None),
            causing_weapon: Some("minecraft:iron_sword"),
        },
    );
    hit(
        "damage @e[tag=armed_split,limit=1] 2 minecraft:generic by @e[tag=armed,limit=1] from @e[tag=zed,limit=1]",
        Expect {
            victim: armed_split,
            causer: zombie,
            direct: armed,
            weapon: None,
            causing_weapon: Some("minecraft:iron_sword"),
        },
    );
    hit(
        "damage @e[tag=by_player,limit=1] 2 minecraft:player_attack by @s",
        Expect {
            victim: by_player,
            causer: 7,
            direct: 7,
            weapon: Some(Some("minecraft:diamond_sword")),
            causing_weapon: Some("minecraft:diamond_sword"),
        },
    );
    hit(
        "damage @e[tag=from_player,limit=1] 2 minecraft:generic by @e[tag=direct,limit=1] from @s",
        Expect {
            victim: from_player,
            causer: 7,
            direct: cow,
            weapon: Some(None),
            causing_weapon: Some("minecraft:diamond_sword"),
        },
    );
    hit(
        "damage @s 2 minecraft:mob_attack by @e[tag=zed,limit=1]",
        Expect {
            victim: 7,
            causer: zombie,
            direct: zombie,
            weapon: Some(Some("minecraft:iron_sword")),
            causing_weapon: Some("minecraft:iron_sword"),
        },
    );
    hit(
        "damage @e[tag=lethal,limit=1] 100 minecraft:mob_attack by @e[tag=zed,limit=1]",
        Expect {
            victim: lethal,
            causer: zombie,
            direct: zombie,
            weapon: Some(Some("minecraft:iron_sword")),
            causing_weapon: Some("minecraft:iron_sword"),
        },
    );
}

/// The player in place hits through `/execute in the_nether`: the source still names the player,
/// but a causer in another level than the hit is not lent (`HitHost::causing`).
fn command_across_dimensions(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    seen: &Mutex<Vec<Seen>>,
) {
    use sunrise_gameplay::game::server_side::native_living_refs::tests::force_load_the_nether;
    force_load_the_nether(game, lp);
    game.set_allow_commands(true);
    let nether = "execute in minecraft:the_nether run";
    let summon = format!("{nether} summon minecraft:pig 8.5 70 8.5 {{NoAI:1b,Tags:[\"fresh\"]}}");
    assert!(game.run_command(lp, &summon), "{summon}");
    seen.lock().unwrap().clear();
    let command = format!("{nether} damage @e[tag=fresh,limit=1] 2 minecraft:generic by @s");
    assert!(game.run_command(lp, &command), "{command}");
    let hooks = std::mem::take(&mut *seen.lock().unwrap());
    for name in ["incoming", "post"] {
        let hit = hooks
            .iter()
            .find(|hit| hit.hook == name)
            .unwrap_or_else(|| panic!("no {name} for {command}"));
        assert_eq!(
            (hit.source_causing, hit.source_direct),
            (7, 7),
            "{command}: {hit:?}"
        );
        assert_eq!(hit.causing, None, "{command}: {hit:?}");
    }
}

#[test]
#[ignore = "daily"]
fn a_hit_listener_reads_the_causer_at_each_damage_site() {
    const CASE: &str = "SUNRISE_TEST_HIT_CAUSERS";
    if run_fresh_cases(
        "cut_layout::game::server_side::native_hit_causer_tests::a_hit_listener_reads_the_causer_at_each_damage_site",
        CASE,
        &[
            "projectile",
            "explosion",
            "thorns",
            "sting",
            "firework",
            "fangs",
            "skull",
            "trident",
            "wind",
            "guest",
            "guest_player",
            "guest_post",
            "self",
        ],
    ) {
        return;
    }
    let case = std::env::var(CASE).unwrap();
    match case.as_str() {
        "guest" => with_guest_probe(guest),
        "guest_player" => with_guest_probe(guest_player),
        "guest_post" => with_guest_probe(guest_post),
        _ => with_probe(|game, lp, seen, mark| match case.as_str() {
            "projectile" => projectile(game, lp, seen),
            "explosion" => explosion(game, lp, seen),
            "thorns" => thorns(game, lp, seen, mark),
            "sting" => sting(game, lp, seen),
            "firework" => firework(game, lp, seen),
            "fangs" => fangs(game, lp, seen),
            "skull" => skull(game, lp, seen),
            "trident" => trident(game, lp, seen, mark),
            "wind" => wind(game, lp, seen),
            "self" => self_caused(game, lp, seen),
            other => panic!("unknown case {other}"),
        }),
    }
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[test]
#[ignore = "daily"]
fn a_command_damage_lends_its_causing_entity() {
    if run_fresh_cases(
        "cut_layout::game::server_side::native_hit_causer_tests::a_command_damage_lends_its_causing_entity",
        "SUNRISE_TEST_COMMAND_CAUSER",
        &["command", "dimension"],
    ) {
        return;
    }
    let case = std::env::var("SUNRISE_TEST_COMMAND_CAUSER").unwrap();
    with_probe(|game, lp, seen, _| match case.as_str() {
        "command" => command(game, lp, seen),
        "dimension" => command_across_dimensions(game, lp, seen),
        other => panic!("unknown case {other}"),
    });
}
