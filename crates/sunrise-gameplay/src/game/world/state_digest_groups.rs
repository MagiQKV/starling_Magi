use super::{random_words, vec3};
use crate::game::ServerGame;
use crate::game::server_side::lan_crafting::NO_RECORD;
use crate::game::server_side::players::ServerPlayersRef;
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    hash::{DefaultHasher, Hash, Hasher},
    mem::discriminant,
};
use sunrise_core::{
    geometry::Vec3,
    nbt::{JavaString, Tag, numeric_int},
};
use sunrise_gameplay_common::game::{
    FallingBlock, boats_common::Boat, commands_common::Target, dragon_common::dragon_part_id,
    entity::Entity, fireworks::Rocket, fishing_common::State, general::GeneralRow,
    minecarts::Minecart, native_entity_base::NativeEntityBase, tnt_common::PrimedTnt,
};
use sunrise_items::{
    equipment::Equipment,
    item_nbt::item_to_nbt,
    items::{ItemStack, Items},
};
use sunrise_level::effects::{EffectInstance, PlayerEffects};
use sunrise_sim::{
    entities::{ArmorStand, ExperienceOrb, ItemEntity},
    lan::GuestRead,
    mobs::{MobRead, leash::Holder},
    motion::PlayerMotion,
    nether_portal::PortalState,
    pose::SizeAnswer,
    projectiles::{Projectile, ProjectileKind},
    store::{
        base::{
            BaseFlags, EntityBase as StoreBase, SHARED_FLAG_GLOWING, SHARED_FLAG_INVISIBLE,
            SHARED_FLAG_ON_FIRE,
        },
        column::SlotColumn,
        entity_store::DisplayBody,
        occupant::ServerOccupant,
    },
    thrown_trident::ThrownTrident,
};

#[derive(Default)]
pub(super) struct EntityGroups {
    pub(super) identity: DefaultHasher,
    pub(super) shared: DefaultHasher,
    visited: BTreeSet<u32>, // LOOKUP
}

#[path = "state_digest_bodies.rs"]
mod bodies;

#[path = "state_digest_memory.rs"]
mod memory;

pub(super) use bodies::BodyDigest;

fn tag(h: &mut impl Hasher, value: &Tag) {
    match value {
        Tag::Compound(fields) => {
            value.id().hash(h);
            let mut entries: Vec<_> = fields.iter().collect();
            entries.sort_unstable_by_key(|&(key, _)| key);
            entries.len().hash(h);
            for (key, value) in entries {
                key.hash(h);
                tag(h, value);
            }
        }
        Tag::List(values) => {
            value.id().hash(h);
            values.len().hash(h);
            for value in values {
                tag(h, value);
            }
        }
        value => value.hash(h),
    }
}

fn optional_tag(h: &mut impl Hasher, value: Option<&Tag>) {
    value.is_some().hash(h);
    if let Some(value) = value {
        tag(h, value);
    }
}

fn stack(h: &mut impl Hasher, value: Option<&ItemStack>, items: &Items) {
    value.is_some().hash(h);
    if let Some(value) = value {
        tag(h, &item_to_nbt(value, items));
    }
}

fn vec_bits<const N: usize>(v: [f64; N]) -> [u64; N] {
    v.map(f64::to_bits)
}

fn vec3_bits(v: Vec3) -> [u64; 3] {
    vec_bits([v.x, v.y, v.z])
}

fn rotation(v: [f32; 2]) -> [u32; 2] {
    v.map(f32::to_bits)
}

#[derive(Default)]
pub(super) struct Shared<'a> {
    uuid: Option<[i32; 4]>,
    fire: Option<i32>,
    air: Option<i32>,
    portal: Option<i32>,
    active_portal: Option<PortalState>,
    base: Option<NativeEntityBase>,
    no_gravity: Option<bool>,
    silent: Option<bool>,
    no_physics: Option<bool>,
    invisible: Option<bool>,
    name_visible: Option<bool>,
    visual_fire: Option<bool>,
    invulnerable_time: Option<i32>,
    ticks_frozen: Option<i32>,
    fall_distance: Option<f64>,
    size: Option<SizeAnswer>,
    ground: Option<bool>,
    collisions: [Option<bool>; 4],
    name: Option<&'a Tag>,
    text: Option<&'a sunrise_game_data::text::Text>,
    literal_name: Option<&'a str>,
}

impl<'a> Shared<'a> {
    fn of_store(lp: &'a crate::game::server_side::ServerTurn, base: &StoreBase) -> Self {
        let synced = base.synced();
        let flag = |flag| base.flags.contains(flag);
        Self {
            uuid: Some(base.uuid),
            fire: Some(base.fire_ticks),
            air: Some(synced.air),
            portal: Some(base.portal_cooldown),
            base: Some(NativeEntityBase {
                fire_ticks: base.fire_ticks,
                invulnerable: flag(BaseFlags::INVULNERABLE),
                no_gravity: synced.no_gravity(),
                silent: synced.silent(),
                glowing: synced.shared_flag(SHARED_FLAG_GLOWING),
            }),
            no_physics: Some(flag(BaseFlags::NO_PHYSICS)),
            invisible: Some(synced.shared_flag(SHARED_FLAG_INVISIBLE)),
            name_visible: Some(synced.custom_name_visible()),
            visual_fire: Some(flag(BaseFlags::HAS_VISUAL_FIRE)),
            ticks_frozen: Some(synced.ticks_frozen),
            fall_distance: Some(base.fall_distance),
            ground: Some(flag(BaseFlags::ON_GROUND)),
            collisions: [
                Some(flag(BaseFlags::HORIZONTAL_COLLISION)),
                Some(flag(BaseFlags::VERTICAL_COLLISION)),
                Some(flag(BaseFlags::VERTICAL_COLLISION_BELOW)),
                Some(flag(BaseFlags::MINOR_HORIZONTAL_COLLISION)),
            ],
            name: lp
                .common
                .lv
                .store
                .cold(base.key())
                .and_then(|cold| cold.custom_name()),
            ..Self::default()
        }
    }
}

pub(super) trait SharedEntity {
    fn shared_ground_state(
        &self,
        base: &StoreBase,
    ) -> Option<sunrise_world::ground_support::GroundState>;
    fn shared_body_fall_distance(&self) -> f64;
    fn shared_size_answer(&self) -> Option<SizeAnswer>;
    fn shared_is_no_gravity(&self) -> bool;
    fn shared_no_physics(&self) -> bool;
}

impl SharedEntity for MobRead<'_> {
    fn shared_ground_state(
        &self,
        base: &StoreBase,
    ) -> Option<sunrise_world::ground_support::GroundState> {
        Some(self.mob.ground.with_flags(base.flags))
    }
    fn shared_body_fall_distance(&self) -> f64 {
        self.base.fall_distance
    }
    fn shared_size_answer(&self) -> Option<SizeAnswer> {
        None
    }
    fn shared_is_no_gravity(&self) -> bool {
        self.synced.no_gravity()
    }
    fn shared_no_physics(&self) -> bool {
        self.base.flags.contains(BaseFlags::NO_PHYSICS)
    }
}

pub(super) trait SharedParts: SharedEntity {
    fn target(&self, base: &StoreBase) -> Target;
    fn shared(&self, _game: &ServerGame<'_>, _base: &StoreBase) -> Shared<'_> {
        Shared::default()
    }
}

macro_rules! shared_parts {
    ($ty:ty, $kind:ident $(, |$e:ident, $game:ident, $base:ident| $shared:expr)?) => {
        impl SharedEntity for $ty {
            fn shared_ground_state(&self, base: &StoreBase) -> Option<sunrise_world::ground_support::GroundState> {
                Entity::ground_state(self, base)
            }
            fn shared_body_fall_distance(&self) -> f64 {
                Entity::body_fall_distance(self)
            }
            fn shared_size_answer(&self) -> Option<SizeAnswer> {
                Entity::size_answer(self)
            }
            fn shared_is_no_gravity(&self) -> bool {
                sunrise_sim::entity_rules::EntityRules::is_no_gravity(self)
            }
            fn shared_no_physics(&self) -> bool {
                Entity::no_physics(self)
            }
        }
        impl SharedParts for $ty {
            fn target(&self, base: &StoreBase) -> Target {
                Target::$kind(base.id.get())
            }
            $(
                fn shared(&self, $game: &ServerGame<'_>, $base: &StoreBase) -> Shared<'_> {
                    let $e = self;
                    $shared
                }
            )?
        }
    };
}

impl SharedParts for MobRead<'_> {
    fn target(&self, base: &StoreBase) -> Target {
        Target::Mob(base.id.get())
    }
    fn shared(&self, _game: &ServerGame<'_>, _base: &StoreBase) -> Shared<'_> {
        Shared {
            fire: Some(self.base.fire_ticks),
            air: Some(self.synced.air()),
            base: Some(NativeEntityBase {
                fire_ticks: self.base.fire_ticks,
                invulnerable: self.base.flags.contains(BaseFlags::INVULNERABLE),
                no_gravity: self.synced.no_gravity(),
                silent: self.synced.silent(),
                glowing: self.synced.glowing_flag(),
            }),
            invisible: Some(self.synced.invisible()),
            name_visible: Some(self.synced.name_visible()),
            invulnerable_time: Some(self.mob.invulnerable_time),
            ticks_frozen: Some(self.synced.ticks_frozen()),
            collisions: [None, None, Some(self.mob.vertical_collision_below), None],
            name: self.synced.custom_name(),
            ..Shared::default()
        }
    }
}
shared_parts!(ItemEntity, Item, |e, _game, base| Shared {
    fire: Some(base.fire_ticks),
    fall_distance: Some(base.fall_distance),
    collisions: [None, Some(e.vertical_collision), None, None],
    ..Shared::default()
});
shared_parts!(Boat, Boat, |e, _game, base| Shared {
    fire: Some(base.fire_ticks),
    ticks_frozen: Some(e.ticks_frozen),
    ..Shared::default()
});
shared_parts!(Minecart, Cart, |e, _game, _base| Shared {
    fire: Some(e.fire_ticks),
    ticks_frozen: Some(e.ticks_frozen),
    ..Shared::default()
});
shared_parts!(ArmorStand, Stand, |e, _game, base| Shared {
    fire: Some(base.fire_ticks),
    fall_distance: Some(base.fall_distance),
    air: Some(e.air),
    text: e.custom_name.as_ref(),
    invisible: Some(e.invisible),
    name_visible: Some(e.name_visible),
    ..Shared::default()
});
shared_parts!(PrimedTnt, Tnt);
shared_parts!(FallingBlock, Falling, |e, _game, _base| Shared {
    uuid: e.saved.as_ref().map(|s| s.0),
    fire: Some(e.fire_ticks),
    active_portal: Some(e.portal),
    ..Shared::default()
});
shared_parts!(ExperienceOrb, Orb, |e, _game, base| Shared {
    fire: Some(base.fire_ticks),
    fall_distance: Some(base.fall_distance),
    air: Some(e.air),
    ..Shared::default()
});
shared_parts!(Projectile, Projectile, |e, game, base| Shared {
    uuid: Some(base.uuid),
    fire: Some(e.arrow.as_ref().map_or(e.fire_ticks, |a| a.fire_ticks)),
    air: Some(e.air_supply),
    visual_fire: Some(e.has_visual_fire),
    portal: matches!(e.kind, ProjectileKind::EnderPearl)
        .then(|| game.pearl_portal_cooldown(base.id.get())),
    ..Shared::default()
});
shared_parts!(Rocket, Rocket, |e, _game, _base| Shared {
    silent: Some(e.silent),
    ..Shared::default()
});
shared_parts!(ThrownTrident, Trident, |e, _game, _base| Shared {
    fire: Some(e.fire_ticks),
    ..Shared::default()
});
shared_parts!(GeneralRow, General, |e, _game, _base| Shared {
    uuid: Some(e.uuid),
    fire: Some(e.base.fire_ticks),
    base: Some(e.base),
    name_visible: Some(e.custom_name_visible),
    ground: Some(e.on_ground),
    collisions: [
        Some(e.horizontal_collision),
        Some(e.vertical_collision),
        Some(e.vertical_collision_below),
        None,
    ],
    text: e.custom_name.as_ref(),
    ..Shared::default()
});

pub(super) fn typed_shared(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    groups: &mut EntityGroups,
    base: &StoreBase,
    e: &impl SharedParts,
) {
    let id = base.id.get();
    let mut live = e.shared(game, base);
    live.uuid = live.uuid.or(Some(base.uuid));
    let ground = e.shared_ground_state(base);
    live.ground = live.ground.or_else(|| ground.map(|g| g.on_ground));
    live.collisions[0] = live.collisions[0].or_else(|| ground.map(|g| g.horizontal_collision));
    live.fall_distance = live.fall_distance.or(Some(e.shared_body_fall_distance()));
    live.size = e.shared_size_answer();
    live.no_gravity = Some(
        live.base
            .map_or_else(|| e.shared_is_no_gravity(), |owned| owned.no_gravity),
    );
    live.no_physics = Some(base.flags.contains(BaseFlags::NO_PHYSICS) || e.shared_no_physics());
    hash_support(&mut groups.shared, ground.as_ref());
    entity_shared(game, lp, groups, id, Some(e.target(base)), live);
}

fn entity_shared(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    groups: &mut EntityGroups,
    id: u32,
    target: Option<Target>,
    live: Shared<'_>,
) {
    let uuid = live.uuid.or_else(|| {
        let Tag::IntArray(words) = game.saved_entity_compound(lp, target?)?.get("UUID")? else {
            return None;
        };
        words.as_slice().try_into().ok()
    });
    groups.visited.insert(id);
    (id, uuid).hash(&mut groups.identity);
    entity_values(game, lp, &mut groups.shared, id, target, live);
}

fn entity_values(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    h: &mut DefaultHasher,
    id: u32,
    target: Option<Target>,
    live: Shared<'_>,
) {
    let raw = target.and_then(|t| game.saved_entity_compound(lp, t));
    let number = |key| raw.and_then(|tag| tag.get(key)).and_then(numeric_int);
    id.hash(h);
    live.fire.or_else(|| number("Fire")).hash(h);
    live.air.or_else(|| number("Air")).hash(h);
    let portal = live
        .active_portal
        .or_else(|| lp.lv.portal_states.entities.get(&id).copied());
    live.portal
        .or_else(|| portal.map(|p| p.cooldown))
        .or_else(|| number("PortalCooldown"))
        .unwrap_or(0)
        .hash(h);
    portal.and_then(|p| p.process).map(process_values).hash(h);
    let base = live.base.unwrap_or_else(|| NativeEntityBase::read(raw));
    (
        base.invulnerable,
        live.no_gravity.unwrap_or(base.no_gravity),
        live.silent.unwrap_or(base.silent),
        base.glowing,
    )
        .hash(h);
    (
        live.invisible,
        live.name_visible
            .or_else(|| number("CustomNameVisible").map(|n| n != 0)),
        live.visual_fire
            .or_else(|| number("HasVisualFire").map(|n| n != 0)),
        live.invulnerable_time
            .or_else(|| number("InvulnerableTime")),
        live.ticks_frozen.or_else(|| number("TicksFrozen")),
        live.no_physics,
    )
        .hash(h);
    live.fall_distance
        .map(f64::to_bits)
        .or_else(|| {
            sunrise_sim::save::float(raw.and_then(|tag| tag.get("fall_distance"))).map(f64::to_bits)
        })
        .hash(h);
    size_values(live.size).hash(h);
    live.ground
        .or_else(|| number("OnGround").map(|n| n != 0))
        .hash(h);
    live.collisions.hash(h);
    if let Some(target) = target {
        let tags: Vec<_> = game.saved_entity_tags(lp, target).iter_utf16().collect();
        tags.hash(h);
    } else {
        0usize.hash(h);
    }
    let text_tag = live
        .text
        .map(|text| sunrise_game_data::scoreboard::json_to_tag(&text.component_view()));
    let literal_tag = live.literal_name.map(|name| Tag::String(name.into()));
    optional_tag(
        h,
        live.name
            .or(text_tag.as_ref())
            .or(literal_tag.as_ref())
            .or_else(|| raw.and_then(|tag| tag.get("CustomName"))),
    );
}

fn size_values(
    size: Option<SizeAnswer>,
) -> Option<(
    std::mem::Discriminant<mod_api::Pose>,
    [u32; 3],
    Option<[u32; 3]>,
)> {
    size.map(|s| {
        (
            discriminant(&s.pose),
            s.vanilla.map(f32::to_bits),
            s.size.map(|size| size.map(f32::to_bits)),
        )
    })
}

fn hash_support(
    h: &mut DefaultHasher,
    ground: Option<&sunrise_world::ground_support::GroundState>,
) {
    ground
        .map(|g| (g.on_ground_no_blocks, g.supporting_block))
        .hash(h);
}

fn process_values(
    p: sunrise_sim::nether_portal::Process,
) -> (sunrise_core::position::BlockPos, i32, bool) {
    (p.entry, p.time, p.inside)
}

fn portal_values(p: PortalState) -> (i32, Option<(sunrise_core::position::BlockPos, i32, bool)>) {
    (p.cooldown, p.process.map(process_values))
}

fn text(h: &mut DefaultHasher, text: Option<&sunrise_game_data::text::Text>) {
    let tag = text.map(|text| sunrise_game_data::scoreboard::json_to_tag(&text.component_view()));
    optional_tag(h, tag.as_ref());
}

#[derive(Default)]
struct Group {
    hash: DefaultHasher,
    count: usize,
}

impl Group {
    fn row(&mut self, id: u32) -> &mut DefaultHasher {
        self.count += 1;
        id.hash(&mut self.hash);
        &mut self.hash
    }

    fn append(self, out: &mut String, name: &str) {
        write!(out, "{name}={}:{:016x} ", self.count, self.hash.finish()).unwrap();
    }
}

fn rows<'a, T>(
    lp: &'a crate::game::server_side::ServerTurn,
    column: &'a SlotColumn<T>,
) -> impl Iterator<Item = (u32, &'a StoreBase, &'a T)> {
    column.iter().filter_map(|(key, e)| {
        let base = lp.common.lv.store.base(key)?;
        Some((base.id.get(), base, e))
    })
}

fn cold_random(
    lp: &crate::game::server_side::ServerTurn,
    base: &StoreBase,
) -> Option<(u64, Option<u64>)> {
    if let Some(d) = lp.common.lv.bodies.dragons.get(base.key()) {
        return Some(random_words(&d.random));
    }
    let cold = lp.common.lv.store.cold(base.key())?;
    cold.random.as_ref().map(random_words)
}

fn display_of<'a>(
    lp: &'a crate::game::server_side::ServerTurn,
    base: &StoreBase,
) -> Option<&'a DisplayBody> {
    lp.common.lv.store.body(base.key())?.display_body()
}

pub(super) fn level(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    shared: &mut EntityGroups,
    details: Option<&mut String>,
) -> String {
    let mut out = String::new();
    let items = game.common.res.items();
    hangings(game, lp, shared, items).append(&mut out, "hangings");
    decorations(game, lp, shared, &mut out);
    transient(game, lp, shared, items, &mut out);
    end_entities(game, lp, shared, items, &mut out);
    server_projectiles(game, lp, shared, items, &mut out);
    seats(game, lp).append(&mut out, "seats");
    players(game, lp, items, details).append(&mut out, "players");
    memory::level(game, lp, shared, &mut out);
    memory::server(game, lp, items, &mut out);
    out.pop();
    out
}

fn hangings(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    shared: &mut EntityGroups,
    items: &Items,
) -> Group {
    let mut group = Group::default();
    for (id, _, e) in rows(lp, &lp.common.lv.bodies.paintings) {
        let h = group.row(id);
        "painting".hash(h);
        (
            e.pos,
            e.facing,
            &e.variant,
            &e.asset,
            e.width,
            e.height,
            e.check_interval,
            e.ticks,
        )
            .hash(h);
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Painting(id)),
            Shared::default(),
        );
    }
    for (id, base, e) in rows(lp, &lp.common.lv.bodies.item_frames) {
        let h = group.row(id);
        "item_frame".hash(h);
        (
            e.pos,
            e.facing,
            e.glow,
            e.rotation,
            e.drop_chance.to_bits(),
            e.fixed,
            e.invisible,
            e.check_interval,
            e.ticks,
            cold_random(lp, base),
        )
            .hash(h);
        stack(h, e.item.as_ref(), items);
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Frame(id)),
            Shared {
                name: e.custom_name.as_ref(),
                invisible: Some(e.invisible),
                ..Shared::default()
            },
        );
    }
    group
}

fn decorations(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    shared: &mut EntityGroups,
    out: &mut String,
) {
    let mut cushions = Group::default();
    for (id, base, e) in rows(lp, &lp.common.lv.bodies.cushions) {
        let h = cushions.row(id);
        vec3(h, base.position());
        (e.pos, e.yaw.to_bits(), e.color, e.check_interval).hash(h);
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Cushion(id)),
            Shared {
                name: e.custom_name.as_ref(),
                ..Shared::default()
            },
        );
    }
    cushions.append(out, "cushions");

    let mut others = Group::default();
    for (id, base, e) in rows(lp, &lp.common.lv.bodies.others) {
        let h = others.row(id);
        e.kind.hash(h);
        vec3(h, e.position);
        (rotation([e.yaw, e.pitch]), e.knot_check).hash(h);
        if let Some(Tag::Compound(raw)) = lp.common.lv.store.raw(base.key()) {
            let mut payload: Vec<_> = raw
                .iter()
                .filter(|(key, value)| !other_shared_key(key, value))
                .collect();
            payload.sort_unstable_by_key(|&(key, _)| key);
            payload.len().hash(h);
            for (key, value) in payload {
                key.hash(h);
                tag(h, value);
            }
        } else {
            0usize.hash(h);
        }
        let display = display_of(lp, base);
        display.is_some().hash(h);
        if let Some(display) = display {
            hash_display(h, display);
        }
        e.interaction
            .map(|i| {
                (
                    i.width.to_bits(),
                    i.height.to_bits(),
                    i.response,
                    i.attack.map(|a| (a.player, a.timestamp)),
                    i.interaction.map(|a| (a.player, a.timestamp)),
                )
            })
            .hash(h);
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Other(id)),
            Shared {
                size: e.size_answer,
                ..Shared::default()
            },
        );
    }
    others.append(out, "other_entities");

    let mut knots = Group::default();
    for (id, _, e) in rows(lp, &lp.common.lv.bodies.knots) {
        let h = knots.row(id);
        (
            e.fence,
            e.check_interval,
            e.invulnerable,
            e.no_gravity,
            e.silent,
            e.glowing,
        )
            .hash(h);
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Knot(id)),
            Shared {
                fire: Some(e.fire_ticks),
                ..Shared::default()
            },
        );
    }
    for (id, _, e) in rows(lp, &lp.common.lv.bodies.mobs)
        .filter(|(_, _, e)| e.extra.leash.is_some() || e.extra.leash_pending.is_some())
    {
        (0u8, id, e.extra.leash_player, e.extra.leash_knot_id).hash(&mut knots.hash);
        hash_leash(&mut knots.hash, e.extra.leash, e.extra.leash_pending);
    }
    for (id, _, e) in rows(lp, &lp.common.lv.bodies.boats)
        .filter(|(_, _, e)| e.leash.is_some() || e.leash_pending.is_some())
    {
        (1u8, id, e.leash_player, e.leash_knot_id).hash(&mut knots.hash);
        hash_leash(&mut knots.hash, e.leash, e.leash_pending);
    }
    knots.append(out, "leash_knots");
}

fn other_shared_key(key: &JavaString, value: &Tag) -> bool {
    let named = |name: &str| key.0.iter().copied().eq(name.encode_utf16());
    if named("UUID") {
        matches!(value, Tag::IntArray(words) if words.len() == 4)
    } else if named("Tags") {
        matches!(value, Tag::List(values) if values.iter().all(|v| matches!(v, Tag::String(_))))
    } else if named("CustomName") {
        true
    } else {
        ["Fire", "Air", "OnGround", "PortalCooldown"]
            .into_iter()
            .any(named)
            && numeric_int(value).is_some()
    }
}

fn hash_leash(
    h: &mut DefaultHasher,
    holder: Option<Holder>,
    pending: Option<sunrise_sim::mobs::leash::Pending>,
) {
    use sunrise_sim::mobs::leash::Pending;
    discriminant(&holder).hash(h);
    if let Some(holder) = holder {
        discriminant(&holder).hash(h);
        match holder {
            Holder::Player => {}
            Holder::Mob(id) | Holder::Boat(id) => id.hash(h),
            Holder::Knot(at) => at.hash(h),
        }
    }
    discriminant(&pending).hash(h);
    if let Some(pending) = pending {
        discriminant(&pending).hash(h);
        match pending {
            Pending::Uuid(uuid) => uuid.hash(h),
            Pending::Knot(at) => at.hash(h),
        }
    }
}

fn hash_display(h: &mut DefaultHasher, body: &DisplayBody) {
    let d = body.display();
    for vector in [
        d.data_translation_id.as_slice(),
        &d.data_left_rotation_id,
        &d.data_scale_id,
        &d.data_right_rotation_id,
    ] {
        for value in vector {
            value.to_bits().hash(h);
        }
    }
    (
        d.data_billboard_render_constraints_id,
        d.data_brightness_override_id,
        [
            d.data_view_range_id,
            d.data_shadow_radius_id,
            d.data_shadow_strength_id,
            d.data_width_id,
            d.data_height_id,
        ]
        .map(f32::to_bits),
        d.data_glow_color_override_id,
        d.data_transformation_interpolation_duration_id,
        d.data_transformation_interpolation_start_delta_ticks_id,
        d.data_pos_rot_interpolation_duration_id,
        body.latch_flags,
        body.interpolation_ticks,
    )
        .hash(h);
    body.text().is_some().hash(h);
    if let Some(text) = body.text() {
        tag(h, &text.data_text_id.0);
        (
            text.data_line_width_id,
            text.data_background_color_id,
            text.data_text_opacity_id,
            text.data_style_flags_id,
        )
            .hash(h);
    }
}

fn transient(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    shared: &mut EntityGroups,
    items: &Items,
    out: &mut String,
) {
    let mut fangs = Group::default();
    for (id, base, e) in rows(lp, &lp.common.lv.bodies.fangs) {
        let h = fangs.row(id);
        let visual_fire = base.flags.contains(BaseFlags::HAS_VISUAL_FIRE);
        (
            vec3_bits(base.position()),
            base.yaw.to_bits(),
            e.warmup,
            e.life,
            e.owner,
            e.started,
            base.synced().shared_flag(SHARED_FLAG_ON_FIRE),
            visual_fire,
            cold_random(lp, base),
        )
            .hash(h);
        vec3(h, base.velocity);
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Fangs(id)),
            Shared {
                fire: Some(base.fire_ticks),
                visual_fire: Some(visual_fire),
                ..Shared::default()
            },
        );
    }
    fangs.append(out, "fangs");

    let mut lightning = Group::default();
    for (id, base, e) in rows(lp, &lp.common.lv.bodies.bolts) {
        let h = lightning.row(id);
        (
            vec3_bits(base.position()),
            rotation([base.yaw, base.pitch]),
            base.fall_distance.to_bits(),
            e.life,
            e.flashes,
            e.seed,
            e.visual_only,
            e.fires,
            e.cause,
            cold_random(lp, base),
        )
            .hash(h);
        vec3(h, base.velocity);
        (
            &e.strike.converted,
            &e.strike.hit,
            &e.strike.hit_items,
            &e.strike.spared,
        )
            .hash(h);
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Bolt(id)),
            Shared::of_store(lp, base),
        );
    }
    lightning.append(out, "lightning");

    let mut spawners = Group::default();
    for (id, base, e) in rows(lp, &lp.common.lv.bodies.ominous_spawners) {
        let h = spawners.row(id);
        let visual_fire = base.flags.contains(BaseFlags::HAS_VISUAL_FIRE);
        (
            vec3_bits(base.position()),
            e.spawn_item_after,
            e.tick_count,
            base.synced().shared_flag(SHARED_FLAG_ON_FIRE),
            visual_fire,
        )
            .hash(h);
        stack(h, Some(&e.item), items);
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Spawner(id)),
            Shared {
                uuid: Some(e.uuid),
                fire: Some(base.fire_ticks),
                visual_fire: Some(visual_fire),
                ..Shared::default()
            },
        );
    }
    spawners.append(out, "ominous_spawners");

    let mut hooks = Group::default();
    let mut entries: Vec<_> = rows(lp, &lp.common.lv.bodies.hooks).collect();
    entries.sort_unstable_by_key(|&(id, _, _)| id);
    for (id, base, e) in entries {
        let h = hooks.row(id);
        vec3(h, base.position());
        vec3(h, base.velocity);
        hash_support(h, Some(&e.ground));
        discriminant(&e.state).hash(h);
        if let State::Hooked(id) = e.state {
            id.hash(h);
        }
        (
            e.owner_ref,
            e.hooked_in,
            e.left_owner,
            rotation([e.yaw, e.pitch]),
            e.tick_count,
            e.life,
            e.nibble,
            e.time_until_lured,
            e.time_until_hooked,
            e.fish_angle.to_bits(),
            e.out_of_water,
            e.open_water,
        )
            .hash(h);
        (e.luck, e.lure, e.last_deflected_by, cold_random(lp, base)).hash(h);
        e.medium
            .as_ref()
            .map(|medium| (medium.mod_id, &medium.loot_table, medium.lure_ticks))
            .hash(h);
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Hook(id)),
            Shared {
                uuid: Some(base.uuid),
                fire: Some(e.base.fire_ticks),
                base: Some(e.base),
                ground: Some(e.ground.on_ground),
                ..Shared::default()
            },
        );
    }
    hooks.append(out, "fishing_hooks");
}

fn server_projectiles(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    shared: &mut EntityGroups,
    items: &Items,
    out: &mut String,
) {
    let potions = Group::default();
    potions.append(out, "server_thrown_potions");
    let mut eyes = Group::default();
    for (id, base, e) in rows(lp, &lp.common.lv.bodies.eyes) {
        let h = eyes.row(id);
        (
            vec3_bits(base.position()),
            vec3_bits(base.velocity),
            e.target.map(|t| vec_bits(t.to_array())),
            e.life,
            e.survive,
            base.synced().shared_flag(SHARED_FLAG_ON_FIRE),
            cold_random(lp, base),
        )
            .hash(h);
        stack(h, Some(&*e.item), items);
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Eye(id)),
            Shared::of_store(lp, base),
        );
    }
    eyes.append(out, "server_thrown_eyes");
}

fn end_entities(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    shared: &mut EntityGroups,
    items: &Items,
    out: &mut String,
) {
    let mut crystals = Group::default();
    for (id, _, e) in rows(lp, &lp.common.lv.bodies.crystals) {
        let h = crystals.row(id);
        vec3(h, e.position);
        (
            rotation(e.rotation),
            e.show_bottom,
            e.time,
            e.beam,
            e.invulnerable,
            e.fall.1.to_bits(),
        )
            .hash(h);
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Crystal(id)),
            Shared {
                fire: Some(e.fire),
                ground: Some(e.fall.0),
                fall_distance: Some(e.fall.1),
                size: e.size_answer,
                ..Shared::default()
            },
        );
    }
    crystals.append(out, "end_crystals");

    let mut dragon = Group::default();
    for (id, _base, e) in rows(lp, &lp.common.lv.bodies.dragons) {
        let h = dragon.row(id);
        vec3(h, e.position);
        vec3(h, e.velocity);
        (
            rotation([e.yaw, e.pitch]),
            e.body_yaw.to_bits(),
            e.head_yaw.to_bits(),
            e.yaw_accel.to_bits(),
            e.health.to_bits(),
            e.hurt_time,
            e.death_time,
            e.death_canceled,
            e.in_wall,
            e.ticks,
            e.no_ai,
            random_words(&e.random),
        )
            .hash(h);
        (
            e.flame_count,
            e.flame_ended,
            e.sitting_damage.to_bits(),
            e.invulnerable,
            e.last_hurt.to_bits(),
            e.target,
            e.aggressive,
            e.left_handed,
            e.persistent,
        )
            .hash(h);
        hash_phase(h, &e.phase);
        bodies::equipment(h, &e.equipment, items);
        bodies::living_attributes(h, &e.live);
        (
            e.hurt_by_player.map(|(who, tick)| (fight_who(who), tick)),
            e.last_source,
            e.last_hurt_mob,
            e.growl,
            e.ambient_time,
            e.nodes,
            e.strafe_request.map(fight_who),
        )
            .hash(h);
        e.nearest_crystal
            .and_then(|key| lp.common.lv.store.base(key))
            .map(|base| base.id.get())
            .hash(h);
        for delay in 0..e.history.len() {
            let (height, yaw) = e.sample_lerp(delay, 0.0);
            (height.to_bits(), yaw.to_bits()).hash(h);
        }
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Dragon(id)),
            Shared::default(),
        );
        for (i, part) in e.parts.iter().enumerate() {
            let id = dragon_part_id(id, i);
            let h = dragon.row(id);
            vec3(h, part.0);
            vec3(h, part.1);
            entity_shared(
                game,
                lp,
                shared,
                id,
                Some(Target::DragonPart(id)),
                Shared {
                    uuid: Some(part.3),
                    ..Shared::default()
                },
            );
        }
    }
    dragon.append(out, "dragon");

    let mut clouds = Group::default();
    for (id, _, e) in rows(lp, &lp.common.lv.bodies.clouds) {
        let h = clouds.row(id);
        (
            vec_bits(e.at),
            vec_bits(e.motion),
            e.fall_distance.to_bits(),
            e.radius.to_bits(),
            e.first_tick,
            e.age,
            e.duration,
            e.from_dragon,
        )
            .hash(h);
        hash_victims(h, &e.victims);
        e.potion.is_some().hash(h);
        if let Some(potion) = &e.potion {
            let s = &potion.settings;
            (
                s.wait_time,
                s.reapplication_delay,
                s.radius_on_use.to_bits(),
                s.duration_on_use,
                s.duration_scale.to_bits(),
                potion.radius_per_tick.to_bits(),
                potion.color,
                potion.owner,
                potion.guest,
            )
                .hash(h);
            optional_tag(h, potion.contents.to_nbt().as_ref());
            hash_victims(h, &potion.victims);
            text(h, Some(&potion.source));
            potion.custom_particle.is_some().hash(h);
            if let Some(particle) = &potion.custom_particle {
                particle_options(h, &particle.options, items);
            }
            optional_tag(
                h,
                potion
                    .custom_particle
                    .as_ref()
                    .and_then(|p| p.vanilla_tag.as_ref()),
            );
        }
        entity_shared(
            game,
            lp,
            shared,
            id,
            Some(Target::Cloud(id)),
            Shared {
                fire: Some(e.fire_ticks),
                fall_distance: Some(e.fall_distance),
                ..Shared::default()
            },
        );
    }
    clouds.append(out, "breath_clouds");
}

fn fight_who(who: sunrise_gameplay_common::game::dragon_common::FightWho) -> Option<u32> {
    use sunrise_gameplay_common::game::dragon_common::FightWho;
    match who {
        FightWho::Host => None,
        FightWho::Guest(conn) => Some(conn),
    }
}

fn particle_options(
    h: &mut DefaultHasher,
    p: &sunrise_level::particle_options::ParticleOptions,
    items: &Items,
) {
    use mod_api::PositionSource;
    (
        discriminant(&p.ty),
        &p.block,
        p.color.map(f32::to_bits),
        p.scale.to_bits(),
        p.to_color.map(f32::to_bits),
        p.trail.map(|(at, ticks)| (vec_bits(at), ticks)),
        &p.item,
        p.geyser
            .map(|(blocks, impulse)| (blocks, impulse.to_bits())),
        &p.mod_particle,
        p.typed_particle
            .as_ref()
            .map(|(typed, limit)| (typed.key(), limit)),
        &p.source,
    )
        .hash(h);
    stack(h, p.item_stack.as_ref(), items);
    p.vibration.is_some().hash(h);
    if let Some((listener, at, ticks)) = &p.vibration {
        (discriminant(listener), vec_bits(*at), ticks).hash(h);
        match listener {
            PositionSource::Block(at) => at.hash(h),
            PositionSource::Entity { id, y_offset } => (id, y_offset.to_bits()).hash(h),
            _ => (),
        }
    }
    p.polytone_seed.is_some().hash(h);
    if let Some(seed) = &p.polytone_seed {
        for map in [&seed.fields, &seed.customs] {
            map.len().hash(h);
            for (name, value) in map {
                (name, value.to_bits()).hash(h);
            }
        }
    }
}

fn hash_victims(
    h: &mut DefaultHasher,
    victims: &[(sunrise_gameplay_common::game::potions_common::Victim, i32)],
) {
    use sunrise_gameplay_common::game::{dragon_common::FightWho, potions_common::Victim};
    let mut victims: Vec<_> = victims
        .iter()
        .map(|&(who, until)| {
            let (kind, id) = match who {
                Victim::Mob(id) => (0, id),
                Victim::Player(FightWho::Host) => (1, 0),
                Victim::Player(FightWho::Guest(conn)) => (2, conn),
            };
            (kind, id, until)
        })
        .collect();
    victims.sort_unstable();
    victims.hash(h);
}

fn hash_phase(h: &mut DefaultHasher, phase: &sunrise_gameplay_common::game::dragon_common::Phase) {
    use sunrise_gameplay_common::game::dragon_common::{FightWho, Phase};
    phase.id().hash(h);
    let (target, path) = match phase {
        Phase::Holding {
            path,
            target,
            clockwise,
        } => {
            clockwise.hash(h);
            (target, path.as_ref())
        }
        Phase::Strafe {
            charge,
            path,
            target,
            clockwise,
            player,
        } => {
            (
                *charge,
                *clockwise,
                player.map(|who| match who {
                    FightWho::Host => None,
                    FightWho::Guest(conn) => Some(conn),
                }),
            )
                .hash(h);
            (target, path.as_ref())
        }
        Phase::Takeoff {
            first,
            path,
            target,
        } => {
            first.hash(h);
            (target, path.as_ref())
        }
        Phase::LandingApproach { path, target } => (target, path.as_ref()),
        Phase::Landing { target } | Phase::Hover { target } => (target, None),
        Phase::Charging { target, since } => {
            since.hash(h);
            (target, None)
        }
        Phase::Dying { target, time } => {
            time.hash(h);
            (target, None)
        }
        Phase::Scanning { time } => return time.hash(h),
        Phase::Attacking { ticks } | Phase::Flaming { ticks } => return ticks.hash(h),
    };
    target.is_some().hash(h);
    if let Some(target) = target {
        vec3(h, *target);
    }
    path.is_some().hash(h);
    if let Some(path) = path {
        (path.0.next, &path.0.nodes).hash(h);
    }
}

fn seats(game: &ServerGame<'_>, lp: &crate::game::server_side::ServerTurn) -> Group {
    let store = &lp.common.lv.store;
    let entities = store.iter_live_bases().filter_map(|(key, base)| {
        let vehicle = store.riding().vehicle_of(ServerOccupant::Entity(key))?;
        Some((base.id.get(), store.base(vehicle.entity_key()?)?.id.get()))
    });
    let host = lp
        .common
        .pl
        .player
        .iter()
        .filter(|_| local_player_here(lp))
        .filter_map(|p| Some((p.entity_id as u32, game.server_acting_vehicle_id(lp)?)));
    let guests = level_guests(game, lp)
        .filter_map(|p| Some((p.entity_id as u32, guest_vehicle(game, lp, p)?)));
    hash_seats(entities.chain(host).chain(guests), |vehicle| {
        game.seated_passengers(lp, vehicle)
    })
}

fn hash_seats(
    edges: impl IntoIterator<Item = (u32, u32)>,
    passengers: impl Fn(u32) -> Vec<(i64, u32, bool)>,
) -> Group {
    let mut edges: Vec<_> = edges.into_iter().collect();
    edges.sort_unstable();
    let vehicles: BTreeSet<_> = edges.iter().map(|&(_, vehicle)| vehicle).collect(); // LOOKUP
    let mut group = Group::default();
    for (rider, vehicle) in edges {
        vehicle.hash(group.row(rider));
    }
    vehicles.len().hash(&mut group.hash);
    // ORDER-FREE: sorted keys
    for vehicle in vehicles {
        vehicle.hash(&mut group.hash);
        let mut seats = passengers(vehicle);
        seats.sort_by_key(|&(place, _, _)| place);
        seats.len().hash(&mut group.hash);
        for (_, rider, player) in seats {
            (rider, player).hash(&mut group.hash);
        }
    }
    group
}

fn local_player_here(lp: &crate::game::server_side::ServerTurn) -> bool {
    lp.common.pl.player.is_some()
}

fn guest_vehicle(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    p: &sunrise_sim::lan::guest::Guest,
) -> Option<u32> {
    let body = game.server.players.player_body_of(p.player)?;
    game.server_vehicle_id_of(lp, body)
}

fn level_guests<'a>(
    game: &'a ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
) -> impl Iterator<Item = &'a sunrise_sim::lan::guest::Guest> {
    let dim = lp.common.lv.dim().id();
    game.server
        .lan
        .iter()
        .flat_map(|host| host.hub.guests.iter())
        .filter(move |g| g.placed && g.dimension == dim)
}

struct PlayerRow<'a> {
    hash: &'a mut DefaultHasher,
    detail: Option<&'a mut String>,
}

impl<'a> PlayerRow<'a> {
    fn new(
        hash: &'a mut DefaultHasher,
        mut detail: Option<&'a mut String>,
        id: u32,
        name: &str,
    ) -> Self {
        if let Some(out) = &mut detail {
            write!(out, "  p\tid={id}\tname={}", name.escape_debug()).unwrap();
        }
        Self { hash, detail }
    }

    fn finish(self) {
        if let Some(detail) = self.detail {
            detail.push('\n');
        }
    }

    fn component(&mut self, label: &str, hash: impl Fn(&mut DefaultHasher)) {
        hash(self.hash);
        if let Some(detail) = &mut self.detail {
            let mut part = DefaultHasher::new();
            hash(&mut part);
            write!(detail, "\t{label}={:016x}", part.finish()).unwrap();
        }
    }

    fn value(&mut self, label: &str, value: impl Hash + std::fmt::Debug) {
        value.hash(self.hash);
        if let Some(detail) = &mut self.detail {
            write!(detail, "\t{label}={value:?}").unwrap();
        }
    }

    fn statistics(&mut self, values: &sunrise_gameplay_common::stats::StatValues) {
        self.component("statistics", |h| values.hash(h));
        if let Some(detail) = &mut self.detail {
            for (category, stats) in values {
                for (name, value) in stats.iter().filter(|&(_, &value)| value != 0) {
                    write!(
                        detail,
                        "\tstat:{}/{}={value}",
                        category.escape_debug(),
                        name.escape_debug()
                    )
                    .unwrap();
                }
            }
        }
    }
}

fn players(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    items: &Items,
    mut details: Option<&mut String>,
) -> Group {
    let mut group = Group::default();
    let c = &game.common;
    if let Some(p) = lp
        .common
        .pl
        .player
        .as_ref()
        .filter(|_| local_player_here(lp))
    {
        let id = p.entity_id as u32;
        let mut row = PlayerRow::new(group.row(id), details.as_deref_mut(), id, "local");
        row.value(
            "position",
            (
                p.position.x.to_bits(),
                p.position.y.to_bits(),
                p.position.z.to_bits(),
            ),
        );
        row.value("uuid", game.saved_player_uuid(lp));
        let food = &p.health.food;
        row.value("rotation", rotation([lp.common.pl.yaw, lp.common.pl.pitch]));
        row.value(
            "vitals",
            (
                p.health.health().to_bits(),
                p.health.absorption().to_bits(),
                food.food,
                food.saturation.to_bits(),
            ),
        );
        row.value(
            "experience",
            (
                lp.common.pl.experience.level,
                lp.common.pl.experience.progress.to_bits(),
                lp.common.pl.experience.total,
            ),
        );
        row.value(
            "selected_and_mode",
            (lp.common.pl.selected, c.mode_id(&lp.common)),
        );
        row.value("vehicle", game.server_acting_vehicle_id(lp));
        row.value("motion", Some(motion_values(p)));
        player_items(
            &mut row,
            (
                &lp.common.pl.inventory,
                &lp.common.pl.armor,
                lp.common.pl.offhand.as_ref(),
                &lp.common.pl.equipment,
            ),
            items,
        );
        row.component("ender_chest", |h| {
            bodies::slots(h, lp.pl.ender_items.iter(), items)
        });
        row.component("craft_grid", |h| {
            bodies::slots(h, lp.common.pl.craft_grid.iter(), items)
        });
        row.component("carried", |h| {
            stack(h, lp.common.pl.carried.as_ref(), items)
        });
        row.value(
            "score_seed",
            (lp.common.pl.player_score, lp.pl.data.xp_seed),
        );
        row.value("sleep", (lp.common.pl.sleeping, lp.common.pl.sleep_timer));
        row.value(
            "spawn",
            lp.common.pl.spawn.map(|v| vec_bits([v.x, v.y, v.z])),
        );
        row.value(
            "item_use",
            (
                lp.common.pl.using,
                lp.common.pl.use_duration,
                lp.common.pl.use_delay,
            ),
        );
        row.value(
            "attack_shield_xp_delay",
            (lp.pl.attack_ticks, lp.pl.shield_cooldown, lp.pl.xp_delay),
        );
        row.component("respawn", |h| respawn(h, lp.pl.respawn.live().as_ref()));
        row.component("cooldowns", |h| cooldowns(h, &lp.common.pl.cooldowns));
        row.statistics(&lp.common.pl.stats.values);
        row.component("body", |h| player_body(h, p));
        effects(&mut row, &lp.common.pl.potion_effects);
        row.component("shared", |h| {
            entity_values(
                game,
                lp,
                h,
                id,
                Some(Target::Player),
                Shared {
                    fire: Some(p.fire_ticks),
                    air: Some(p.air),
                    active_portal: Some(lp.common.pl.portal_player),
                    invulnerable_time: Some(p.health.invulnerable_time),
                    ticks_frozen: Some(p.ticks_frozen),
                    size: p.size_answer,
                    ground: Some(p.ground.on_ground),
                    collisions: player_collisions(p),
                    ..Shared::default()
                },
            )
        });
        row.finish();
    }
    let mut guests: Vec<_> = level_guests(game, lp).collect();
    guests.sort_unstable_by_key(|p| p.entity_id);
    for p in guests {
        let id = p.entity_id as u32;
        let h = group.row(id);
        hash_guest(game, lp, h, p, items, details.as_deref_mut());
    }
    group
}

fn hash_guest(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    h: &mut DefaultHasher,
    p: &sunrise_sim::lan::guest::Guest,
    items: &Items,
    detail: Option<&mut String>,
) {
    let id = p.entity_id as u32;
    let players = ServerPlayersRef::new(&game.server.players, &lp.common.pl, &lp.pl);
    let read = GuestRead::of(p, &players).expect(NO_RECORD);
    let body = read.body;
    let mut row = PlayerRow::new(h, detail, id, &p.name);
    row.value("uuid", p.uuid);
    row.value("position", vec_bits(body.body.position()));
    row.value("rotation", rotation([body.yaw, body.pitch]));
    row.value(
        "vitals",
        (
            body.body.health().to_bits(),
            body.body
                .motion()
                .map(|m| m.health.absorption().to_bits())
                .or_else(|| body.carry.saved_absorption.map(f32::to_bits)),
            body.body.food(),
            body.body.saturation().to_bits(),
        ),
    );
    row.value(
        "experience",
        (
            read.progress.experience.level,
            read.progress.experience.progress.to_bits(),
            read.progress.experience.total,
        ),
    );
    row.value(
        "selected_and_mode",
        (read.player.selected, read.mode.game_mode()),
    );
    row.value("vehicle", guest_vehicle(game, lp, p));
    row.value(
        "motion",
        body.body.motion().map(motion_values).or_else(|| {
            body.carry.loaded_body.map(|b| {
                (
                    vec_bits(b.velocity),
                    b.fall_distance.to_bits(),
                    b.food_exhaustion.to_bits(),
                    b.food_tick_timer,
                )
            })
        }),
    );
    let held =
        crate::game::server_side::lan_crafting::record_view(&game.server.players, lp, p.player);
    player_items(
        &mut row,
        (
            held.items.inventory,
            held.items.armor,
            held.items.offhand.as_ref(),
            held.items.equipment,
        ),
        items,
    );
    row.component("ender_chest", |h| {
        bodies::slots(h, held.ender.iter(), items)
    });
    row.component("craft_grid", |h| {
        bodies::slots(h, held.craft2.iter(), items)
    });
    row.component("carried", |h| stack(h, held.items.carried.as_ref(), items));
    row.component("craft_result", |h| {
        stack(h, held.craft2_result.as_ref(), items)
    });
    row.value(
        "score_seed",
        (read.progress.score, read.progress.data.xp_seed),
    );
    row.value("sleep", (read.mode.sleeping, read.mode.sleep_timer));
    row.value("spawn", read.mode.spawn.map(|v| vec_bits([v.x, v.y, v.z])));
    row.value(
        "movement_flags",
        (
            body.presence.sneaking,
            body.body.sprinting(),
            body.body.fall_flying(),
            read.pose().id(),
            body.death.dead,
        ),
    );
    row.value(
        "respawn",
        read.mode
            .respawn_saved
            .map(|(dim, at, yaw, pitch, forced)| (dim, at, rotation([*yaw, *pitch]), forced)),
    );
    let a = read.mode.abilities;
    row.value(
        "abilities",
        (
            a.invulnerable,
            a.flying,
            a.may_fly,
            a.instabuild,
            a.may_build,
            rotation([a.flying_speed, a.walking_speed]),
        ),
    );
    effects(&mut row, read.progress.effects);
    let motion = body.body.motion();
    row.component("body", |h| {
        if let Some(motion) = motion {
            player_body(h, motion);
        } else {
            optional_tag(h, body.carry.carried_attributes.as_ref());
            body.carry
                .loaded_body
                .map(|b| (b.ticks_frozen, b.invulnerable, b.invulnerable_time))
                .hash(h);
        }
    });
    let play = game
        .server
        .lan
        .as_ref()
        .and_then(|host| game.server.players.by_conn(host, p.conn));
    row.value("guest_play", play.is_some());
    if let Some(play) = play {
        row.value(
            "item_use",
            (
                play.common.using,
                play.common.use_duration,
                play.common.use_delay,
            ),
        );
        row.value(
            "attack_shield_xp_delay",
            (
                play.server.attack_ticks,
                play.server.shield_cooldown,
                play.server.xp_delay,
            ),
        );
        row.value(
            "digging",
            (
                play.server.digging,
                play.server.dig_start,
                play.server.destroy_pos,
                play.server.delayed,
            ),
        );
        row.component("cooldowns", |h| cooldowns(h, &play.common.cooldowns));
        row.statistics(&play.common.stats.values);
        row.component("guest_play_craft_grid", |h| {
            bodies::slots(h, play.common.craft_grid.iter(), items)
        });
    }
    row.component("shared", |h| {
        entity_values(
            game,
            lp,
            h,
            id,
            Some(Target::Guest(p.conn)),
            Shared {
                fire: motion
                    .map(|m| m.fire_ticks)
                    .or_else(|| body.carry.loaded_body.map(|b| b.fire_ticks)),
                air: motion
                    .map(|m| m.air)
                    .or_else(|| body.carry.loaded_body.map(|b| b.air)),
                active_portal: Some(
                    play.map_or_else(PortalState::default, |play| play.common.portal_player),
                ),
                invulnerable_time: motion.map(|m| m.health.invulnerable_time),
                ticks_frozen: motion.map(|m| m.ticks_frozen),
                size: motion.and_then(|m| m.size_answer),
                ground: Some(body.body.on_ground()),
                collisions: motion.map_or([None; 4], player_collisions),
                ..Shared::default()
            },
        )
    });
    row.finish();
}

fn respawn(
    h: &mut DefaultHasher,
    point: Option<&crate::game::server_side::respawn_anchor::RespawnConfig>,
) {
    point
        .map(|p| (p.dim.id(), p.pos, rotation([p.yaw, p.pitch]), p.forced))
        .hash(h);
}

fn cooldowns(h: &mut DefaultHasher, cooldowns: &sunrise_items::cooldowns::Cooldowns) {
    let mut groups: Vec<_> = cooldowns.remaining().collect();
    groups.sort_unstable_by_key(|&(group, _)| group);
    groups.len().hash(h);
    for (name, remaining) in groups {
        (name, remaining, cooldowns.percent(name, 0.0).to_bits()).hash(h);
    }
}

fn player_body(h: &mut DefaultHasher, p: &PlayerMotion) {
    (
        p.shift_key_down,
        p.sprinting,
        p.fall_flying,
        p.swimming,
        p.pose.id(),
        p.ticks_frozen,
        p.invulnerable,
        p.health.permanently_invulnerable,
        p.health.invulnerable_time,
        p.health.dead,
        random_words(&p.random),
    )
        .hash(h);
    hash_support(h, Some(&p.ground));
    bodies::attributes(h, &p.attributes);
}

fn player_collisions(p: &PlayerMotion) -> [Option<bool>; 4] {
    [
        Some(p.collision.horizontal),
        Some(p.collision.vertical),
        Some(p.collision.below),
        Some(p.collision.minor),
    ]
}

fn motion_values(p: &PlayerMotion) -> ([u64; 3], u64, u32, i32) {
    (
        vec_bits([p.velocity.x, p.velocity.y, p.velocity.z]),
        p.fall_distance.to_bits(),
        p.health.food.exhaustion.to_bits(),
        p.health.food.timer,
    )
}

type PlayerItems<'a> = (
    &'a [Option<ItemStack>],
    &'a [Option<ItemStack>; 4],
    Option<&'a ItemStack>,
    &'a Equipment,
);

fn player_items(
    row: &mut PlayerRow<'_>,
    (inventory, armor, offhand, extra): PlayerItems<'_>,
    items: &Items,
) {
    row.component("inventory", |h| {
        inventory.len().hash(h);
        for slot in inventory {
            stack(h, slot.as_ref(), items);
        }
    });
    row.component("armor", |h| {
        for slot in armor {
            stack(h, slot.as_ref(), items);
        }
    });
    row.component("equipment", |h| {
        for slot in extra.iter() {
            stack(h, slot.as_ref(), items);
        }
    });
    row.component("offhand", |h| stack(h, offhand, items));
}

fn effects(row: &mut PlayerRow<'_>, effects: &PlayerEffects) {
    row.value("effects_tick", effects.tick_count);
    row.component("effects", |h| {
        effects.list.len().hash(h);
        for active in &effects.list {
            effect(h, active);
        }
    });
}

fn effect(h: &mut DefaultHasher, active: &EffectInstance) {
    let mut next = Some(active);
    while let Some(EffectInstance {
        id,
        duration,
        amplifier,
        ambient,
        visible,
        show_icon,
        hidden,
        ..
    }) = next
    {
        (true, id, duration, amplifier, ambient, visible, show_icon).hash(h);
        next = hidden.as_deref();
    }
    false.hash(h);
}

#[cfg(test)]
mod tests {
    use super::{super::hasher, *};

    #[test]
    fn player_detail_preserves_hash_writes_and_lists_nonzero_stats() {
        let values = sunrise_gameplay_common::stats::StatValues::from([(
            "minecraft:custom".into(),
            std::collections::BTreeMap::from([
                ("minecraft:play_time".into(), 29),
                ("minecraft:deaths".into(), 0),
                ("minecraft:walk_one_cm".into(), 17),
            ]),
        )]);
        let expected = {
            let mut h = hasher();
            (2u32, 4u32, 20i32, -1i32).hash(&mut h);
            values.hash(&mut h);
            h.finish()
        };
        let digest = |detail| {
            let mut h = hasher();
            let mut row = PlayerRow {
                hash: &mut h,
                detail,
            };
            row.value("first", 2u32);
            row.value("rest", (4u32, 20i32, -1i32));
            row.statistics(&values);
            h.finish()
        };
        let mut detail = String::new();
        assert_eq!(digest(None), expected);
        assert_eq!(digest(Some(&mut detail)), expected);
        assert!(detail.ends_with(
            "\tstat:minecraft:custom/minecraft:play_time=29\tstat:minecraft:custom/minecraft:walk_one_cm=17"
        ));
    }

    #[test]
    fn seat_digest_preserves_boarding_order_but_ignores_edge_enumeration() {
        let digest = |edges: [(u32, u32); 3], order: [(i64, u32); 2]| {
            hash_seats(edges, |vehicle| match vehicle {
                10 => order
                    .into_iter()
                    .map(|(place, id)| (place, id, false))
                    .collect(),
                11 => vec![(0, 13, false)],
                _ => unreachable!(),
            })
            .hash
            .finish()
        };
        let edges = [(11, 10), (12, 10), (13, 11)];
        assert_eq!(
            digest(edges, [(0, 11), (1, 12)]),
            digest([edges[2], edges[0], edges[1]], [(1, 12), (0, 11)])
        );
        assert_ne!(
            digest(edges, [(0, 11), (1, 12)]),
            digest(edges, [(0, 12), (1, 11)])
        );
        assert_ne!(
            digest(edges, [(0, 11), (1, 12)]),
            digest([(11, 10), (12, 10), (13, 10)], [(0, 11), (1, 12)])
        );
    }

    #[test]
    fn resident_seats_keep_gameplay_order_on_equal_places() {
        let seats = |order: [u32; 2]| {
            hash_seats([(11, 10), (12, 10)], |_| {
                order.into_iter().map(|id| (0, id, false)).collect()
            })
            .hash
            .finish()
        };
        assert_ne!(seats([11, 12]), seats([12, 11]));
    }

    #[test]
    fn malformed_saved_shared_fields_remain_in_the_other_payload() {
        assert!(other_shared_key(&"UUID".into(), &Tag::IntArray(vec![0; 4])));
        assert!(!other_shared_key(
            &"UUID".into(),
            &Tag::IntArray(vec![0; 3])
        ));
        assert!(other_shared_key(&"Fire".into(), &Tag::Short(1)));
        assert!(!other_shared_key(
            &"Fire".into(),
            &Tag::String("bad".into())
        ));
        assert!(!other_shared_key(
            &"Tags".into(),
            &Tag::List(vec![Tag::Int(1)])
        ));
    }

    #[test]
    fn compound_digest_ignores_map_order_but_preserves_list_order() {
        let digest = |tag_value: Tag| {
            let mut h = hasher();
            tag(&mut h, &tag_value);
            h.finish()
        };
        let list = || Tag::List(vec![Tag::Int(1), Tag::Int(2)]);
        let expected = digest(Tag::compound([("a", list()), ("z", Tag::Int(0))]));
        assert_eq!(
            expected,
            digest(Tag::compound([("z", Tag::Int(0)), ("a", list())]))
        );
        assert_ne!(
            expected,
            digest(Tag::compound([
                ("a", Tag::List(vec![Tag::Int(2), Tag::Int(1)])),
                ("z", Tag::Int(0)),
            ]))
        );
    }
}
