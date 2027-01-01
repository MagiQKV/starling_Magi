//! Book, banner and firework loot functions: `set_book_cover`, `set_written_book_pages`, `set_writable_book_pages`, `set_banner_pattern`, `set_fireworks`, `set_firework_explosion`.
#![deny(clippy::wildcard_enum_match_arm)]
use super::super::LootStackAccess;
use super::super::access::{LootCx, LootError, LootItems};
use super::super::bind::LootGeneration;
use super::super::schema::FunctionBody;
use super::super::visit::VisitStack;
use super::components::{existing_compound, existing_list, json_tag, list_op, put_component};
use serde_json::Value;
use sunrise_core::nbt::{Compound, Tag};

const WRITTEN_BOOK: &str = "minecraft:written_book_content";
const WRITABLE_BOOK: &str = "minecraft:writable_book_content";
const BANNER_PATTERNS: &str = "minecraft:banner_patterns";
const FIREWORKS: &str = "minecraft:fireworks";
const FIREWORK_EXPLOSION: &str = "minecraft:firework_explosion";

fn page_tags(what: &str, pages: &Value) -> Result<Vec<Tag>, LootError> {
    let list = pages
        .as_array()
        .ok_or_else(|| LootError::Effect(format!("{what}: `pages` is not a list")))?;
    list.iter().map(|page| json_tag(what, page)).collect()
}

/// `WrittenBookContent.EMPTY` under the stack's own patch: the codec's required title and author are always present.
fn written_book(view: &dyn LootStackAccess) -> Compound {
    let mut content = existing_compound(view, WRITTEN_BOOK);
    for key in ["title", "author"] {
        if content.get_str(key).is_none() {
            content.insert(key.into(), Tag::String("".into()));
        }
    }
    content
}

fn take_list(content: &mut Compound, key: &str) -> Vec<Tag> {
    if let Some(Tag::List(list)) = content.remove_str(key) {
        list
    } else {
        Vec::new()
    }
}

pub(super) fn apply<I: LootItems>(
    _gen_: &LootGeneration,
    body: &FunctionBody,
    mut stack: I::Candidate,
    cx: &mut LootCx<'_, '_, I>,
    _visit: &mut VisitStack,
) -> Result<I::Candidate, LootError> {
    let items = cx.ops.items;
    match body {
        FunctionBody::SetBookCover {
            title,
            author,
            generation,
        } => {
            let edit = items.edit(&mut stack);
            let mut content = written_book(edit.as_view());
            if let Some(title) = title {
                content.insert("title".into(), json_tag("set_book_cover", title)?);
            }
            if let Some(author) = author {
                content.insert("author".into(), Tag::String((&**author).into()));
            }
            if let Some(generation) = generation {
                content.insert("generation".into(), Tag::Int(*generation));
            }
            put_component(edit, WRITTEN_BOOK, Some(Tag::Compound(content)));
        }
        FunctionBody::SetWrittenBookPages { pages, operation } => {
            let added = page_tags("set_written_book_pages", pages)?;
            let edit = items.edit(&mut stack);
            let mut content = written_book(edit.as_view());
            let old = take_list(&mut content, "pages");
            content.insert(
                "pages".into(),
                Tag::List(list_op(*operation, old, added, usize::MAX)),
            );
            put_component(edit, WRITTEN_BOOK, Some(Tag::Compound(content)));
        }
        FunctionBody::SetWritableBookPages { pages, operation } => {
            let added = page_tags("set_writable_book_pages", pages)?;
            let edit = items.edit(&mut stack);
            let mut content = existing_compound(edit.as_view(), WRITABLE_BOOK);
            let old = take_list(&mut content, "pages");
            content.insert(
                "pages".into(),
                Tag::List(list_op(*operation, old, added, 100)),
            );
            put_component(edit, WRITABLE_BOOK, Some(Tag::Compound(content)));
        }
        FunctionBody::SetBannerPattern { patterns, append } => {
            let Tag::List(layers) = json_tag("set_banner_pattern", patterns)? else {
                return Err(LootError::Effect(
                    "set_banner_pattern: `patterns` is not a list".into(),
                ));
            };
            let edit = items.edit(&mut stack);
            let layers = if *append {
                let mut all = existing_list(edit.as_view(), BANNER_PATTERNS);
                all.extend(layers);
                all
            } else {
                layers
            };
            put_component(edit, BANNER_PATTERNS, Some(Tag::List(layers)));
        }
        FunctionBody::SetFireworks {
            explosions,
            flight_duration,
        } => {
            let edit = items.edit(&mut stack);
            let mut content = existing_compound(edit.as_view(), FIREWORKS);
            if let Some(duration) = flight_duration {
                let byte = u8::try_from(*duration).map_err(|_| {
                    LootError::Effect("set_fireworks: flight_duration is outside 0..=255".into())
                })?;
                content.insert("flight_duration".into(), Tag::Byte(byte as i8));
            }
            if let Some(operation) = explosions {
                let old = take_list(&mut content, "explosions");
                let added = operation
                    .values
                    .iter()
                    .map(|explosion| json_tag("set_fireworks", explosion))
                    .collect::<Result<Vec<_>, _>>()?;
                content.insert(
                    "explosions".into(),
                    Tag::List(list_op(operation.operation, old, added, 256)),
                );
            }
            put_component(edit, FIREWORKS, Some(Tag::Compound(content)));
        }
        FunctionBody::SetFireworkExplosion {
            shape,
            colors,
            fade_colors,
            trail,
            twinkle,
        } => {
            let edit = items.edit(&mut stack);
            let mut content = existing_compound(edit.as_view(), FIREWORK_EXPLOSION);
            if content.get_str("shape").is_none() {
                content.insert("shape".into(), Tag::String("small_ball".into()));
            }
            if let Some(shape) = shape {
                content.insert("shape".into(), json_tag("set_firework_explosion", shape)?);
            }
            if let Some(colors) = colors {
                content.insert("colors".into(), json_tag("set_firework_explosion", colors)?);
            }
            if let Some(fade_colors) = fade_colors {
                content.insert(
                    "fade_colors".into(),
                    json_tag("set_firework_explosion", fade_colors)?,
                );
            }
            if let Some(trail) = trail {
                content.insert("has_trail".into(), Tag::Byte(i8::from(*trail)));
            }
            if let Some(twinkle) = twinkle {
                content.insert("has_twinkle".into(), Tag::Byte(i8::from(*twinkle)));
            }
            put_component(edit, FIREWORK_EXPLOSION, Some(Tag::Compound(content)));
        }
        FunctionBody::SetCount { .. }
        | FunctionBody::SetItem { .. }
        | FunctionBody::EnchantWithLevels { .. }
        | FunctionBody::EnchantRandomly { .. }
        | FunctionBody::SetEnchantments { .. }
        | FunctionBody::SetCustomData { .. }
        | FunctionBody::SetComponents { .. }
        | FunctionBody::FurnaceSmelt { .. }
        | FunctionBody::EnchantedCountIncrease { .. }
        | FunctionBody::SetDamage { .. }
        | FunctionBody::SetAttributes { .. }
        | FunctionBody::SetName { .. }
        | FunctionBody::ExplorationMap { .. }
        | FunctionBody::SetStewEffect { .. }
        | FunctionBody::CopyName { .. }
        | FunctionBody::SetContents { .. }
        | FunctionBody::ModifyContents { .. }
        | FunctionBody::Filtered { .. }
        | FunctionBody::LimitCount { .. }
        | FunctionBody::ApplyBonus { .. }
        | FunctionBody::SetLootTable { .. }
        | FunctionBody::ExplosionDecay
        | FunctionBody::SetLore { .. }
        | FunctionBody::FillPlayerHead { .. }
        | FunctionBody::CopyCustomData { .. }
        | FunctionBody::CopyState { .. }
        | FunctionBody::SetPotion { .. }
        | FunctionBody::SetRandomDyes { .. }
        | FunctionBody::SetRandomPotion { .. }
        | FunctionBody::SetInstrument { .. }
        | FunctionBody::Sequence { .. }
        | FunctionBody::CopyComponents { .. }
        | FunctionBody::ToggleTooltips { .. }
        | FunctionBody::SetOminousBottleAmplifier { .. }
        | FunctionBody::SetCustomModelData { .. }
        | FunctionBody::Discard
        | FunctionBody::Registered(_) => {
            return Err(LootError::Effect(format!(
                "function {:?} was routed to the books module",
                body.kind()
            )));
        }
    }
    Ok(stack)
}
