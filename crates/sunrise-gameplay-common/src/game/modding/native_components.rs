//! Native item data component helpers.
#[allow(unused_imports)]
use crate::game::CommonGame as Game;
use crate::game::native_hooks::creator_mod_id::GameHooks as _;
#[allow(unused_imports)]
use sunrise_core::nbt::Tag;
#[allow(unused_imports)]
pub use sunrise_items::items::ItemStack;

/// Use the attack calculations with a private RNG snapshot, never the world's live source.
pub fn stack_attack_bonus_preview(
    enchantments: &sunrise_items::enchant::Enchantments,
    stack: &ItemStack,
    ctx: &sunrise_items::enchant::EffectContext<'_>,
    random: &sunrise_core::random::LegacyRandom,
    base: f32,
) -> f32 {
    let mut random = random.clone();
    let enchanted = crate::game::combat_common::stack_enchanted_damage(
        enchantments,
        stack,
        ctx,
        &mut random,
        base,
    ) - base;
    let (fall, flying) = ctx.direct_motion.unwrap_or_default();
    let smash = if &*stack.item == "minecraft:mace"
        && crate::game::mace_common::can_smash(fall, flying)
    {
        crate::game::mace_common::stack_smash_damage(enchantments, stack, fall, ctx, &mut random)
    } else {
        0.0
    };
    enchanted + smash
}

impl crate::game::CommonGame<'_> {
    /// Item `item`'s default value of component `component`, in its prototype
    /// (`Item.components().get`): `minecraft:max_damage` on an iron sword is `250`, data
    /// packs' and native mods' changes included. Read from the item report's JSON, so a
    /// number is an `Int`, `Long` or `Double` and a boolean a `Byte`. None where the item
    /// hasn't the component, and for an unknown item.
    pub fn item_default_component(&self, item: mod_api::ItemKey, component: &str) -> Option<Tag> {
        let item = mod_api::__private::item_key_id(item)?;
        let prototype = self.pack.item_models.prototypes.get(item)?;
        Some(sunrise_game_data::scoreboard::json_to_tag(
            prototype.get(component)?,
        ))
    }
    /// `Item.getName(ItemStack)` of a mod item: what its `item_name` Part
    /// answers, or `None` for the default. One table lookup for an item no
    /// Part names.
    pub fn mod_item_name(&self, stack: &ItemStack) -> Option<sunrise_game_data::text::Text> {
        sunrise_sim::stations::item_name_part(&self.loop_context, stack)
    }
    /// Effective components, including defaults and removals, in the gameplay component view.
    pub(in crate::game) fn item_combat_component(
        &self,
        stack: &ItemStack,
        id: &str,
    ) -> Option<serde_json::Value> {
        self.pack
            .item_models
            .components_view(&sunrise_sim::item_models::stack_view(stack))
            .get(id)
            .cloned()
    }
    /// Materialize the effective enchantments for both attacks and detached previews.
    pub fn item_combat_stack(&self, stack: &ItemStack) -> ItemStack {
        let mut effective = stack.clone();
        let enchantments = self
            .item_combat_component(stack, "minecraft:enchantments")
            .unwrap_or_else(|| serde_json::json!({}));
        let tag = sunrise_game_data::scoreboard::json_to_tag(
            &serde_json::json!({"minecraft:enchantments": enchantments}),
        );
        let (_, extra) = sunrise_items::item_data::decode_components(Some(&tag));
        effective.data_mut().enchantments =
            extra.map_or_else(Vec::new, |data| data.enchantments.clone());
        effective
    }
}

pub trait NativeComponentsGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// Metadata backing ItemResource::damageable through the gameplay property path.
    fn item_resource_damageable(&self, stack: &ItemStack) -> bool {
        sunrise_sim::stations::is_damageable(self.items(), stack)
    }
    /// Metadata backing ItemResource::foil through the gameplay property path.
    fn item_resource_foil(&self, stack: &ItemStack) -> bool {
        stack.has_foil(
            self.items()
                .enchantments
                .props(&stack.item)
                .and_then(|p| p.glint),
        )
    }
    /// Metadata backing ItemResource::repairable through the gameplay property path.
    fn item_resource_repairable(&self, stack: &ItemStack, material: mod_api::ItemKey) -> bool {
        let Some(id) = mod_api::__private::item_key_id(material) else {
            return false;
        };
        let Some(item) = self.items().get(id) else {
            return false;
        };
        let material = ItemStack {
            item: item.id.clone(),
            count: 1,
            damage: 0,
            extra: None,
        };
        sunrise_sim::stations::is_valid_repair_item(
            &self.items().enchantments,
            self.items(),
            stack,
            &material,
        )
    }
    /// `JukeboxSong::fromStack`: resolves `stack`'s effective `minecraft:jukebox_playable` component against the current side's `minecraft:jukebox_song` registry.
    fn jukebox_song(&self, stack: &ItemStack) -> Option<mod_api::JukeboxSongInfo> {
        let remote = self.side_remote_registry_names().map(|names| names.dynamic);
        resolve_jukebox_song(stack, self.items(), remote)
    }
    /// Item `item`'s cooking-fuel burn time in ticks (`FuelValues.burnDuration` of its `cooking_fuel`
    /// component, the data pack's context int provider resolved), None where it is no fuel. API
    /// @API:item_components@.
    fn item_burn_time(&self, item: mod_api::ItemKey) -> Option<i32> {
        let item = mod_api::__private::item_key_id(item)?;
        let (time, _) = self.items().get(item)?.fuel.as_ref()?;
        Some(sunrise_world::loot::providers::eval_const_int(
            self.items().loot_generation(),
            time,
        ))
    }
    /// Item `item`'s chance to raise a composter's level (its `compostable` component's layers provider
    /// resolved), None where it is not compostable. API @API:item_components@.
    fn item_compost_chance(&self, item: mod_api::ItemKey) -> Option<f32> {
        let item = mod_api::__private::item_key_id(item)?;
        let layers = self.items().get(item)?.compostable.as_ref()?;
        Some(sunrise_world::loot::providers::eval_layer_chance(
            self.items().loot_generation(),
            layers,
        ))
    }
    /// The slot `stack` is equipped to (`Equippable.slot`) after its component patch, behind
    /// `ItemResource::equippable_slot`, through the opaque backend. API @API:item_components@.
    fn item_equippable_slot(&self, stack: &ItemStack) -> Option<String> {
        sunrise_sim::item_sync::equippable_slot(stack, self.items())
    }
    /// `InstrumentItem.getUseDuration`: effective named or inline instrument; no instrument means zero.
    fn native_item_instrument_duration(&self, stack: &ItemStack) -> i32 {
        if !stack.carries_component(self.items().get(&stack.item), "minecraft:instrument") {
            return 0;
        }
        if let Some(value) = stack
            .data()
            .and_then(|data| data.other("minecraft:instrument"))
        {
            return match value {
                Tag::String(id) => self
                    .items()
                    .instruments
                    .get(&id.to_string_lossy())
                    .map_or(0, |value| value.use_ticks()),
                _ => value
                    .get("use_duration")
                    .and_then(sunrise_items::properties::component_float)
                    .map_or(0, sunrise_items::items::instrument_use_ticks),
            };
        }
        let Some(value) = self
            .pack
            .item_models
            .prototypes
            .get(&*stack.item)
            .and_then(|item| item.get("minecraft:instrument"))
        else {
            return 0;
        };
        match value.as_str() {
            Some(id) => self
                .items()
                .instruments
                .get(id)
                .map_or(0, |value| value.use_ticks()),
            None => value
                .get("use_duration")
                .and_then(serde_json::Value::as_f64)
                .map_or(0, |seconds| {
                    sunrise_items::items::instrument_use_ticks(seconds as f32)
                }),
        }
    }
    /// `ItemStack.getUseDuration`, behind ItemResource's read; gameplay owns the Part call.
    fn item_resource_use_duration(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        stack: &ItemStack,
    ) -> Option<i32> {
        self.items().get(&stack.item)?;
        Some(self.use_duration(lp, stack))
    }
    /// `IItemExtension.getCreatorModId`, behind ItemResource's read: the item
    /// id's namespace, or what the item's `creator_mod_id` Part answers.
    fn item_resource_creator_mod_id(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        stack: &ItemStack,
    ) -> Option<String> {
        self.items().get(&stack.item)?;
        let namespace = stack.item.split_once(':').map_or("minecraft", |(ns, _)| ns);
        let mut mod_id = Some(namespace.to_owned());
        if mod_api::__private::item_listens(mod_api::HookId::CreatorModId, &stack.item) {
            self.native_creator_mod_id(lp, stack, &mut mod_id);
        }
        mod_id
    }
    /// `ItemStack.isBarVisible`, `getBarWidth`, `getBarColor`, before client-only hooks.
    fn item_resource_bar(&self, stack: &ItemStack) -> Option<mod_api::ItemBar> {
        let items = self.items();
        let info = items.get(&stack.item)?;
        let bar = sunrise_items::properties::stack_bar(items, stack, Some(info))?;
        Some(mod_api::ItemBar {
            width: bar.width,
            color: bar.color,
        })
    }
    fn item_resource_attack_damage_bonus(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        stack: &ItemStack,
        attacker: mod_api::LivingRef,
        target: mod_api::EntityRef,
        base_damage: f32,
    ) -> Option<f32> {
        let (_, _, fall, flying) = self.item_combat_actor(lp, attacker)?;
        if self.entity_level(lp, attacker.entity())?.dimension() != lp.common.lv.dim().key()
            || self.entity_level(lp, target)?.dimension() != lp.common.lv.dim().key()
        {
            return None;
        }
        self.native_entity_read_target(lp, target)?;
        let target = self
            .entity_kind(lp, target)?
            .id(crate::game::SideAtRef::as_host(&self.at_ref(lp)))?;
        let actor = self
            .entity_kind(lp, attacker.entity())?
            .id(crate::game::SideAtRef::as_host(&self.at_ref(lp)))?;
        let source = self.item_resource_damage_source(lp, stack, attacker)?;
        let source = source.damage_type.to_string();
        let effective = self.item_combat_stack(stack);
        let clocks = self.common().ui.clocks.loot_values();
        let ctx = sunrise_items::enchant::EffectContext {
            this: Some(target.as_str()),
            attacker: Some(actor.as_str()),
            direct_attacker: Some(actor.as_str()),
            is_direct: true,
            damage_type: Some(&source),
            items: Some(self.items()),
            direct_motion: Some((fall, flying)),
            clocks: Some(&clocks),
            ..Default::default()
        };
        let live = lp.common.lv.world.random.get();
        let snapshot =
            sunrise_core::random::LegacyRandom::from((live.state(), live.cached_gaussian()));
        Some(stack_attack_bonus_preview(
            self.item_enchantments(),
            &effective,
            &ctx,
            &snapshot,
            base_damage,
        ))
    }
    /// Actor state shared by detached stack queries, without swapping equipment or players.
    fn item_combat_actor(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        actor: mod_api::LivingRef,
    ) -> Option<(bool, bool, f64, bool)> {
        self.side_item_combat_actor(lp, actor)
    }
    fn item_resource_entity_attack_range(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        stack: &ItemStack,
        attacker: mod_api::LivingRef,
    ) -> Option<mod_api::ItemAttackRange> {
        self.items().get(&stack.item)?;
        let (player, creative, _, _) = self.item_combat_actor(lp, attacker)?;
        let default =
            self.living_attribute_value(lp, attacker, "minecraft:entity_interaction_range")?;
        Some(self.stack_attack_range(Some(stack), player, creative, default))
    }
    fn item_resource_damage_source(
        &self,
        lp: &crate::game::Turn<Self::TurnSide>,
        stack: &ItemStack,
        attacker: mod_api::LivingRef,
    ) -> Option<mod_api::ItemDamageSource> {
        self.items().get(&stack.item)?;
        let (player, _, fall, flying) = self.item_combat_actor(lp, attacker)?;
        let name = self.stack_melee_damage_type(Some(stack), (fall, flying), player);
        self.health_resources.damage.id(&name)?;
        Some(mod_api::ItemDamageSource {
            damage_type: mod_api::Identifier::parse(&name).ok()?,
            direct: Some(attacker.entity()),
            causing: Some(attacker.entity()),
            position: None,
        })
    }
    fn item_resource_can_be_hurt_by(
        &self,
        stack: &ItemStack,
        source: &mod_api::ItemDamageSource,
    ) -> Option<bool> {
        self.stack_can_be_hurt_by(stack, &source.damage_type.to_string())
    }
    /// `ItemStack.canBeHurtBy`, shared by armour wear and detached stack reads.
    fn stack_can_be_hurt_by(&self, stack: &ItemStack, name: &str) -> Option<bool> {
        self.items().get(&stack.item)?;
        let default = self
            .pack
            .item_models
            .prototypes
            .get(stack.item.as_ref())
            .and_then(|components| components.get("minecraft:damage_resistant"));
        if name == "minecraft:in_fire"
            && let Some(resolved) = self.side_remote_fire_damage()
        {
            return sunrise_sim::item_damage::stack_can_be_hurt_by_resolved(
                default, resolved, stack, name,
            );
        }
        let synced = self.side_remote_registry_names().map(|names| names.dynamic);
        sunrise_sim::item_damage::stack_can_be_hurt_by_with_synced(
            default,
            &self.health_resources.damage,
            synced,
            stack,
            name,
        )
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeComponentsGameExt1<'__sg> for G {}

pub trait NativeComponentsGameExt3<'__sg>: crate::game::SideGame<'__sg> {
    /// `EntityType.getDimensions()` of `entity_type`, from the entity type rows of the game's
    /// resources, as a constructor reads them. None for an unregistered type or one without a
    /// size row.
    fn entity_type_dimensions(&self, entity_type: &str) -> Option<mod_api::EntityTypeDimensions> {
        let id = sunrise_command::args::normalize(entity_type);
        let [width, height, eye_height] =
            crate::game::entity_type_rows::entity_type_rows(&self.options.resources)
                .dimensions(&id)?;
        Some(mod_api::EntityTypeDimensions::new(
            width, height, eye_height,
        ))
    }
    /// `EntityType.is(TagKey)`: whether `entity_type` (`minecraft:player`) is in the entity
    /// type tag `tag` (`minecraft:cannot_be_pushed_onto_boats`).
    fn entity_type_in_tag(&self, entity_type: &str, tag: &str) -> bool {
        self.entity_tag_matches(tag, entity_type)
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> NativeComponentsGameExt3<'__sg> for G {}

use crate::game::side_ops::modapi_modding::ModapiModdingSideGameExt as _;

use crate::game::tables::GameItems as _;

use crate::game::commands_common::CommandsCommonGameExt2 as _;

use crate::game::held_items::HeldItemsGameExt1 as _;

use crate::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

/// Resolve `stack`'s effective `minecraft:jukebox_playable` song against `items` or a remote client's synced registry.
pub(crate) fn resolve_jukebox_song(
    stack: &ItemStack,
    items: &sunrise_items::items::Items,
    remote: Option<&sunrise_protocol::registry::Dynamic>,
) -> Option<mod_api::JukeboxSongInfo> {
    let raw_id = crate::game::jukebox_common::song_of_record(stack, items)?;
    let id = mod_api::Identifier::parse(&raw_id).ok()?;
    if let Some(dynamic) = remote {
        let entries = dynamic.registries.get("minecraft:jukebox_song")?;
        let (_, tag) = entries.iter().find(|(name, _)| name == id.as_str())?;
        return match tag {
            Some(tag) => {
                let song = sunrise_items::items::Song::decode(
                    &sunrise_game_data::scoreboard::tag_to_json(tag),
                )
                .ok()?;
                jukebox_song_info(id, &song)
            }
            None => {
                let song = items.songs.get(id.as_str())?;
                jukebox_song_info(id, song)
            }
        };
    }
    let song = items.songs.get(id.as_str())?;
    jukebox_song_info(id, song)
}

fn jukebox_song_info(
    id: mod_api::Identifier,
    song: &sunrise_items::items::Song,
) -> Option<mod_api::JukeboxSongInfo> {
    let sound_event = mod_api::Identifier::parse(&song.sound).ok()?;
    let length_ticks = u32::try_from(song.length_ticks).ok()?;
    let comparator_output = u8::try_from(song.comparator).ok()?;
    let description = sunrise_sim::api_text::captured_text(&song.description).ok()?;
    Some(mod_api::JukeboxSongInfo::new(
        id,
        sound_event,
        length_ticks,
        comparator_output,
        description,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::prelude::ItemsHost as _;
    use std::collections::HashMap;
    use std::sync::Arc;
    use sunrise_core::nbt::Tag;
    use sunrise_items::items::{Items, Song};

    #[test]
    fn resolve_jukebox_song_reads_default_override_removal_and_remote_synced_songs() {
        let cat_song = Song::decode(&serde_json::json!({
            "sound_event": "minecraft:music_disc.cat",
            "description": {"translate": "jukebox_song.minecraft.cat", "color": "gold", "bold": true},
            "length_in_seconds": 185.0,
            "comparator_output": 2
        }))
        .unwrap();
        let pack_song = Song::decode(&serde_json::json!({
            "sound_event": {"sound_id": "example:music_disc.anthem", "range": 32.0},
            "description": {"selector": "@s", "separator": {"text": ", "}},
            "length_in_seconds": 1.01,
            "comparator_output": 14
        }))
        .unwrap();

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("items.json"),
            r#"{"minecraft:music_disc_cat":{"minecraft:jukebox_playable":"minecraft:cat"},"minecraft:stick":{}}"#,
        )
        .unwrap();
        let defaults = sunrise_world::item_defaults::read(dir.path()).unwrap();
        let mut items = Items::catalog(
            dir.path(),
            &sunrise_world::loot::PackOverlay::NONE,
            &defaults,
        )
        .unwrap();
        items.songs = Arc::new(HashMap::from([
            ("minecraft:cat".to_owned(), cat_song),
            ("example:anthem".to_owned(), pack_song),
        ]));

        let disc = ItemStack::new("minecraft:music_disc_cat", 1);
        let info = resolve_jukebox_song(&disc, &items, None).expect("default disc song");
        assert_eq!(info.id.as_str(), "minecraft:cat");
        assert_eq!(info.sound_event.as_str(), "minecraft:music_disc.cat");
        assert_eq!(info.length_ticks, 3700);
        assert_eq!(info.comparator_output, 2);
        assert_eq!(
            info.description.content,
            mod_api::text::TextContent::Translatable {
                key: "jukebox_song.minecraft.cat".to_owned(),
                fallback: None,
                arguments: Vec::new(),
            }
        );
        assert_eq!(info.description.style.bold, Some(true));
        assert!(info.description.style.color.is_some());

        // Per-stack override displaces the prototype song on a vanilla disc and preserves inline sound, ceil ticks, and selector description.
        let mut overridden_disc = ItemStack::new("minecraft:music_disc_cat", 1);
        overridden_disc.data_mut().set_other(
            "minecraft:jukebox_playable",
            Some(Tag::String("example:anthem".into())),
        );
        let custom =
            resolve_jukebox_song(&overridden_disc, &items, None).expect("data-pack override");
        assert_eq!(custom.id.as_str(), "example:anthem");
        assert_eq!(custom.sound_event.as_str(), "example:music_disc.anthem");
        assert_eq!(custom.length_ticks, 21);
        assert_eq!(custom.comparator_output, 14);
        assert_eq!(
            custom.description.content,
            mod_api::text::TextContent::Selector {
                pattern: "@s".to_owned(),
                separator: Some(Box::new(mod_api::Text::literal(", "))),
            }
        );

        let mut unqualified = ItemStack::new("minecraft:stick", 1);
        unqualified.data_mut().set_other(
            "minecraft:jukebox_playable",
            Some(Tag::String("cat".into())),
        );
        assert_eq!(
            resolve_jukebox_song(&unqualified, &items, None)
                .unwrap()
                .id
                .as_str(),
            "minecraft:cat"
        );

        let mut removed = ItemStack::new("minecraft:music_disc_cat", 1);
        removed.data_mut().set_other(
            "!minecraft:jukebox_playable",
            Some(Tag::Compound(Default::default())),
        );
        assert_eq!(resolve_jukebox_song(&removed, &items, None), None);
        assert_eq!(
            resolve_jukebox_song(&ItemStack::new("minecraft:stick", 1), &items, None),
            None
        );
        let mut unknown = ItemStack::new("minecraft:stick", 1);
        unknown.data_mut().set_other(
            "minecraft:jukebox_playable",
            Some(Tag::String("example:missing".into())),
        );
        assert_eq!(resolve_jukebox_song(&unknown, &items, None), None);
        let mut non_string = ItemStack::new("minecraft:stick", 1);
        non_string.data_mut().set_other(
            "minecraft:jukebox_playable",
            Some(Tag::Compound(Default::default())),
        );
        assert_eq!(resolve_jukebox_song(&non_string, &items, None), None);

        // Remote client reads synced custom songs, prefers a same-key remote payload over local, falls back for known-pack `None`, and rejects unsynced local entries.
        let synced_tag = sunrise_game_data::scoreboard::json_to_tag(&serde_json::json!({
            "sound_event": "remote:music.orbit",
            "description": {"selector": "@p", "separator": {"text": " / "}},
            "length_in_seconds": 10.0,
            "comparator_output": 7
        }));
        let synced_cat_override = sunrise_game_data::scoreboard::json_to_tag(&serde_json::json!({
            "sound_event": {"sound_id": "remote:music.cat_remix"},
            "description": {"translate": "jukebox_song.remote.cat", "italic": true},
            "length_in_seconds": 5.01,
            "comparator_output": 9
        }));
        let mut dynamic = sunrise_protocol::registry::Dynamic::default();
        dynamic.registries.insert(
            "minecraft:jukebox_song".to_owned(),
            vec![
                ("minecraft:cat".to_owned(), None),
                ("remote:orbit".to_owned(), Some(synced_tag.clone())),
            ],
        );
        assert_eq!(
            resolve_jukebox_song(&disc, &items, Some(&dynamic))
                .unwrap()
                .sound_event
                .as_str(),
            "minecraft:music_disc.cat"
        );
        let mut remote_disc = ItemStack::new("minecraft:stick", 1);
        remote_disc.data_mut().set_other(
            "minecraft:jukebox_playable",
            Some(Tag::String("remote:orbit".into())),
        );
        let remote_info =
            resolve_jukebox_song(&remote_disc, &items, Some(&dynamic)).expect("remote song");
        assert_eq!(remote_info.id.as_str(), "remote:orbit");
        assert_eq!(remote_info.sound_event.as_str(), "remote:music.orbit");
        assert_eq!(remote_info.length_ticks, 200);
        assert_eq!(remote_info.comparator_output, 7);
        assert_eq!(
            remote_info.description.content,
            mod_api::text::TextContent::Selector {
                pattern: "@p".to_owned(),
                separator: Some(Box::new(mod_api::Text::literal(" / "))),
            }
        );
        assert_eq!(
            resolve_jukebox_song(&overridden_disc, &items, Some(&dynamic)),
            None
        );

        dynamic.registries.insert(
            "minecraft:jukebox_song".to_owned(),
            vec![
                ("minecraft:cat".to_owned(), Some(synced_cat_override)),
                ("remote:orbit".to_owned(), Some(synced_tag)),
            ],
        );
        let replaced =
            resolve_jukebox_song(&disc, &items, Some(&dynamic)).expect("same-key remote override");
        assert_eq!(replaced.sound_event.as_str(), "remote:music.cat_remix");
        assert_eq!(replaced.length_ticks, 101);
        assert_eq!(replaced.comparator_output, 9);
        assert_eq!(replaced.description.style.italic, Some(true));
    }

    #[test]
    fn partial_and_fake_hosts_decline_jukebox_song_without_panicking() {
        struct BareHost;
        impl mod_api::Host for BareHost {}
        mod_api::impl_host_areas!(BareHost);
        struct BareServerHost;
        impl mod_api::Host for BareServerHost {}
        mod_api::impl_host_areas!(BareServerHost);
        impl mod_api::ServerHost for BareServerHost {}
        mod_api::impl_server_host_areas!(BareServerHost);

        let mut fake = mod_api::testing::FakeHost::new();
        let stick_id = mod_api::Identifier::parse("minecraft:stick").unwrap();
        fake.registries.resolve_items([stick_id.clone()]).unwrap();
        let stick = fake.item_key(&stick_id).expect("stick key");
        let stack = mod_api::ItemStack::new(stick, 1).unwrap();
        assert_eq!(fake.jukebox_song(&stack), None);
        let bare: &dyn mod_api::Host = &BareHost;
        assert_eq!(bare.jukebox_song(&stack), None);
        let bare_mut = BareServerHost;
        let as_read: &dyn mod_api::Host = &bare_mut;
        assert_eq!(as_read.jukebox_song(&stack), None);
    }
}
