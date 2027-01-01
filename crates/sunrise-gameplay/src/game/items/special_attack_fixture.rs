//! Scoped Player.attack follow-up probe; invoked by the dispenser's headless world.
use super::minecarts::{CartKind, Minecart};
use serde_json::Value;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_game_data::Result;
use sunrise_gameplay_common::game::{
    boats_common::Boat, dragon_common::Dragon, resident_state::LevelBodies,
};
use sunrise_items::item_data::parse_stack;
use sunrise_sim::{
    entities::{ArmorStand, ItemFrame, Painting},
    motion::PlayerMotion,
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        entity_store::FamilyBody,
        key::EntityKey,
    },
};

fn fixture_base(id: u32, kind: &str, at: Vec3) -> Result<EntityBase> {
    let kind = mod_api::__private::resolved_entity_type_key(kind).ok_or("fixture kind missing")?;
    let id = mod_api::EntityId::new(id).ok_or("fixture entity id missing")?;
    Ok(EntityBase::new(
        id,
        kind,
        [0, 0, 0, id.get() as i32],
        at,
        DEFAULT_MAX_AIR,
    ))
}

fn admit_fixture(
    game: &mut crate::game::ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    base: EntityBase,
    bounds: Aabb,
    insert: impl FnOnce(&mut LevelBodies, EntityKey),
) -> Result<()> {
    let body = FamilyBody::for_kind(base.kind);
    crate::game::server_side::entity_io::admit_loaded_body(
        game,
        lp,
        base,
        ColdBase::new(),
        bounds,
        body,
        &[],
        true,
        insert,
    )
    .ok_or("fixture admission refused")?;
    Ok(())
}

fn box_of((lo, hi): ([f64; 3], [f64; 3])) -> (Vec3, Aabb) {
    let lo = Vec3::new(lo[0], lo[1], lo[2]);
    (lo, Aabb::new(lo, Vec3::new(hi[0], hi[1], hi[2])))
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game::server_side) fn fixture_special_attack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        op: &Value,
    ) -> Result<Vec<String>> {
        let kind = op["target"]
            .as_str()
            .ok_or("special attack target missing")?;
        let creative = op["creative"].as_bool().unwrap_or(false);
        let mut player = PlayerMotion::new(self.common.motion, Vec3::new(0.5, 0.0, -2.0));
        player.invulnerable = creative;
        player.may_fly = creative;
        player.ground.on_ground = true;
        player.velocity = Vec3::new(0.1, 0.0, 0.1);
        player.fall_distance = op["fall"].as_f64().unwrap_or(0.0);
        if let Some(damage) = op["attack_damage"].as_f64() {
            let key = player
                .attributes
                .key("minecraft:attack_damage")
                .ok_or("attack damage missing")?;
            let handle = player
                .attributes
                .get_instance(Some(key))
                .map_err(|error| format!("attack damage attribute: {error:?}"))?
                .ok_or("attack damage missing")?;
            player
                .attributes
                .edit(&handle, |value, observer| {
                    value.set_base_value(damage, observer)
                })
                .map_err(|error| format!("attack damage update: {error:?}"))?;
        }
        player.set_sprinting(op["sprint"].as_bool().unwrap_or(false))?;
        self.with_console_body(lp, Box::new(player), |game, lp| -> Result<Vec<String>> {
            lp.common.pl.mode = if creative {
                sunrise_command::args::GameMode::Creative
            } else {
                sunrise_command::args::GameMode::Survival
            };
            lp.common.pl.creative = creative;
            lp.common.pl.inventory.fill(None);
            lp.common.pl.inventory[lp.common.pl.selected] =
                parse_stack(op["item"].as_str().unwrap_or("-"))?;
            lp.common.pl.offhand = None;
            // Every case installed a fresh player attribute map; the previous
            // actor's applied-effect cache must not suppress this actor's modifiers.
            game.common.potions = Default::default();
            lp.common.pl.reset_potions();
            lp.pl.reset_potions();
            if op["weakness"].as_bool().unwrap_or(false) {
                game.add_player_effect(
                    lp,
                    sunrise_level::effects::EffectInstance::new("weakness", 200, 0),
                );
            }
            lp.pl.attack_ticks = op["ticks"].as_i64().unwrap_or(20) as i32;
            game.level_data.game_time = 100;
            let at = Vec3::new(0.5, 1.0, 0.5);
            // The fixture targets and the live drops from breaking them share one allocator.
            let center = match kind {
                "boat" => {
                    let id = game.take_entity_id();
                    let boat = Boat::new("oak".into(), at, 0.0);
                    let center = boat.bounds_at(at).center();
                    let base = fixture_base(id, "minecraft:oak_boat", at)?;
                    game.admit_new_boat(lp, base, ColdBase::new(), boat);
                    center
                }
                "cart" => {
                    let id = game.take_entity_id();
                    let cart = Minecart::new(CartKind::Rideable, at);
                    let center = cart.bounds_at(at).center();
                    let base = fixture_base(id, "minecraft:minecart", at)?;
                    game.admit_new_cart(lp, base, ColdBase::new(), cart);
                    center
                }
                "stand" => {
                    let id = game.take_entity_id();
                    let stand_at = Vec3::new(0.5, 0.0, 0.5);
                    let mut stand = ArmorStand::new(stand_at, 0.0);
                    stand.last_hit = if op["break"].as_bool().unwrap_or(false) {
                        100
                    } else {
                        0
                    };
                    let bounds = stand.bounds_at(stand_at);
                    let base = fixture_base(id, "minecraft:armor_stand", stand_at)?;
                    admit_fixture(game, lp, base, bounds, |bodies, key| {
                        bodies.armor_stands.insert(key, stand);
                    })?;
                    bounds.center()
                }
                "dragon" => {
                    let mut dragon = Dragon::new(
                        Vec3::ZERO,
                        0.0,
                        sunrise_level::random_source::fresh_entity_random(),
                    );
                    for part in &mut dragon.parts {
                        part.0 = Vec3::new(100.0, 100.0, 100.0);
                        part.1 = Vec3::ZERO;
                    }
                    dragon.parts[0].0 = at;
                    dragon.parts[0].1 = at;
                    game.admit_dragon(lp, dragon, None)
                        .ok_or("fixture dragon admission refused")?;
                    game.common.special_targets(&lp.common)[0].1.center()
                }
                "painting" => {
                    let id = game.take_entity_id();
                    let painting = Painting {
                        attachment_lifetime: Default::default(),
                        pos: [0, 1, 0],
                        facing: 2,
                        variant: Some("minecraft:kebab".into()),
                        asset: None,
                        width: 1,
                        height: 1,
                        check_interval: 0,
                        ticks: 0,
                    };
                    let (lo, bounds) = box_of(painting.bounds());
                    let base = fixture_base(id, "minecraft:painting", lo)?;
                    admit_fixture(game, lp, base, bounds, |bodies, key| {
                        bodies.paintings.insert(key, painting);
                    })?;
                    bounds.center()
                }
                "frame" | "fixed_frame" | "filled_frame" => {
                    let id = game.take_entity_id();
                    let frame = ItemFrame {
                        attachment_lifetime: Default::default(),
                        pos: [0, 1, 0],
                        facing: 2,
                        glow: false,
                        item: if kind == "filled_frame" {
                            Some(sunrise_items::items::ItemStack::new("minecraft:stone", 1))
                        } else {
                            None
                        },
                        rotation: 0,
                        drop_chance: 1.0,
                        fixed: kind == "fixed_frame",
                        invisible: false,
                        check_interval: 0,
                        ticks: 0,
                        custom_name: None,
                    };
                    let (lo, bounds) = box_of(frame.bounds());
                    let base = fixture_base(id, "minecraft:item_frame", lo)?;
                    admit_fixture(game, lp, base, bounds, |bodies, key| {
                        bodies.item_frames.insert(key, frame);
                    })?;
                    bounds.center()
                }
                _ => return Err(format!("unknown special attack target {kind}").into()),
            };
            let eye = game
                .common
                .eye_position(&lp.common)
                .ok_or("special attack player missing")?;
            let dx = center.x - eye[0];
            let dy = center.y - eye[1];
            let dz = center.z - eye[2];
            lp.common.pl.yaw = (-dx).atan2(dz).to_degrees() as f32; // java-math: probe aim geometry, no vanilla call
            lp.common.pl.pitch = (-dy).atan2((dx * dx + dz * dz).sqrt()).to_degrees() as f32; // java-math: probe aim geometry, no vanilla call
            game.attack(lp);
            // A ray miss must not pass as an accepted hit with an unchanged cost.
            let accepted = match kind {
                "boat" => Some(
                    lp.common
                        .lv
                        .bodies
                        .boats
                        .iter()
                        .next()
                        .is_none_or(|(_, b)| b.hurt_time > 0),
                ),
                "cart" => Some(
                    lp.common
                        .lv
                        .bodies
                        .carts
                        .iter()
                        .next()
                        .is_none_or(|(_, c)| c.hurt_time > 0),
                ),
                "stand" => Some(lp.common.lv.bodies.armor_stands.iter().next().is_none_or(
                    |(_, s)| !op["break"].as_bool().unwrap_or(false) && s.last_hit == 100,
                )),
                "dragon" => Some(
                    lp.common
                        .lv
                        .bodies
                        .dragons
                        .iter()
                        .next()
                        .is_some_and(|(_, d)| d.health < 200.0),
                ),
                _ => None,
            };
            let outcome =
                accepted.map_or("control", |hit| if hit { "accepted" } else { "unchanged" });
            let player = lp
                .common
                .pl
                .player
                .take_live()
                .map(|e| e.into_motion())
                .ok_or("special attack player missing")?;
            Ok(vec![format!(
                "special {outcome} {:08x} {:016x} {:016x} {} {}",
                player.health.food.exhaustion.to_bits(),
                player.velocity.x.to_bits(),
                player.velocity.z.to_bits(),
                player.sprinting,
                lp.pl.attack_ticks
            )])
        })
    }
}
