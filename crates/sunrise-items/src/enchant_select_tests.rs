use super::*;
use sunrise_core::nbt::Compound;

fn pool(items: &Items) -> Vec<Arc<str>> {
    items
        .enchantments
        .list
        .iter()
        .map(|e| e.id.clone())
        .collect()
}

#[test]
fn removed_enchantable_selects_nothing_and_preserves_random() {
    let mut items = crate::enchant::tests::sample_items();
    items.enchantments = crate::enchant::tests::sample().into();
    let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
    sword.data_mut().set_other(
        "!minecraft:enchantable",
        Some(Tag::Compound(Compound::new())),
    );
    let mut random = LegacyRandom::new(11);
    let mut expected = random.clone();
    let picked = items
        .enchantments
        .select(&items, &mut random, &sword, 30, &pool(&items));
    assert!(picked.is_empty());
    assert_eq!(random.next_long(), expected.next_long());
}

#[test]
fn plain_sword_control() {
    let mut items = crate::enchant::tests::sample_items();
    items.enchantments = crate::enchant::tests::sample().into();
    let sword = ItemStack::new("minecraft:diamond_sword", 1);
    let picked = items.enchantments.select(
        &items,
        &mut LegacyRandom::new(11),
        &sword,
        30,
        &pool(&items),
    );
    assert_eq!(
        picked,
        [
            (Arc::from("minecraft:sharpness"), 3),
            (Arc::from("minecraft:unbreaking"), 3)
        ]
    );
}

#[test]
fn selection_reads_the_snapshots_primary_answers() {
    let mut items = crate::enchant::tests::sample_items();
    let enchantments = crate::enchant::tests::sample();
    let sharpness: Arc<str> = "minecraft:sharpness".into();
    enchantments.primary_answers().install(
        [(
            Arc::from("minecraft:diamond_sword"),
            [(sharpness.clone(), false)].into_iter().collect(),
        )]
        .into_iter()
        .collect(),
    );
    items.enchantments = enchantments.into();
    let sword = ItemStack::new("minecraft:diamond_sword", 1);
    let picked = items.enchantments.select(
        &items,
        &mut LegacyRandom::new(11),
        &sword,
        30,
        &pool(&items),
    );
    assert!(!picked.is_empty());
    assert!(picked.iter().all(|(id, _)| *id != sharpness));
}
