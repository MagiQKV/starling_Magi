use std::fmt;
use sunrise_core::{
    java_hash_set::JavaHashSet,
    nbt::{JavaString, Tag},
};

// no wire: borrows the live entity's tags from the host.
/// A borrowed view of an entity's scoreboard tags (`Entity.entityTags()`), compared as a set by exact UTF-16 units.
// exhaustive: its field is private
#[derive(Clone, Copy)]
pub struct EntityTags<'a>(Backing<'a>);

#[derive(Clone, Copy)]
enum Backing<'a> {
    Saved(&'a [Tag]),
    Set(&'a JavaHashSet<JavaString>),
}

enum Units<A, B> {
    Saved(A),
    Set(B),
}

impl<'a, A, B> Iterator for Units<A, B>
where
    A: Iterator<Item = &'a [u16]>,
    B: Iterator<Item = &'a [u16]>,
{
    type Item = &'a [u16];

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Saved(units) => units.next(),
            Self::Set(units) => units.next(),
        }
    }
}

impl<'a> EntityTags<'a> {
    // hidden: only the game constructs a live tag view; not API for mod authors.
    #[doc(hidden)]
    /// Borrow a live tag set; the game's tag authority is the only caller.
    pub fn from_set(set: &'a JavaHashSet<JavaString>) -> Self {
        Self(Backing::Set(set))
    }

    /// Visit tags in the backing order (saved list or set traversal) as their exact UTF-16 units; an unpaired surrogate is kept.
    pub fn iter_utf16(self) -> impl Iterator<Item = &'a [u16]> {
        match self.0 {
            Backing::Saved(tags) => Units::Saved(tags.iter().filter_map(|tag| match tag {
                Tag::String(text) => Some(text.0.as_slice()),
                _ => None,
            })),
            Backing::Set(set) => Units::Set(set.iter().map(|tag| tag.0.as_slice())),
        }
    }

    /// Whether the view contains no string tags.
    pub fn is_empty(&self) -> bool {
        self.iter_utf16().next().is_none()
    }

    /// Compare a Rust string's UTF-16 units with the tags without allocating or replacing unpaired surrogates.
    pub fn contains(&self, tag: &str) -> bool {
        match self.0 {
            Backing::Set(set) => sunrise_core::nbt::with_key(tag, |key| set.contains(key)),
            Backing::Saved(_) => self
                .iter_utf16()
                .any(|units| units.iter().copied().eq(tag.encode_utf16())),
        }
    }

    /// Whether a tag has exactly these UTF-16 code units.
    pub fn contains_utf16(&self, tag: &[u16]) -> bool {
        match self.0 {
            Backing::Set(set) => set.contains(tag),
            Backing::Saved(_) => self.iter_utf16().any(|units| units == tag),
        }
    }
}

impl fmt::Debug for EntityTags<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter_utf16()).finish()
    }
}

impl PartialEq for EntityTags<'_> {
    fn eq(&self, other: &Self) -> bool {
        let is_subset = |left: Self, right: Self| {
            left.iter_utf16()
                .all(|tag| right.iter_utf16().any(|candidate| candidate == tag))
        };
        is_subset(*self, *other) && is_subset(*other, *self)
    }
}

impl Eq for EntityTags<'_> {}

/// Lend the game's saved tag list without exposing NBT to mods.
pub fn borrow_entity_tags(tags: &[Tag]) -> EntityTags<'_> {
    EntityTags(Backing::Saved(tags))
}

#[cfg(test)]
#[test]
fn entity_tag_view_preserves_saved_order_and_exact_strings() {
    let saved = [
        Tag::String(JavaString(vec![0xD800])),
        Tag::Byte(7),
        Tag::String("x".into()),
    ];
    let tags = borrow_entity_tags(&saved);
    assert!(!tags.is_empty());
    assert!(!borrow_entity_tags(&[Tag::String("".into())]).is_empty());
    assert!(borrow_entity_tags(&[Tag::Byte(3)]).is_empty());
    let expected: [&[u16]; 2] = [&[0xD800], &[0x78]];
    assert!(tags.iter_utf16().eq(expected));
    assert!(!tags.contains("\u{fffd}"));
    assert!(
        tags.iter_utf16()
            .any(|units| String::from_utf16_lossy(units) == "\u{fffd}")
    );
    assert_eq!(format!("{tags:?}"), "[[55296], [120]]");
}

#[cfg(test)]
#[test]
fn entity_tag_view_equality_uses_exact_utf16_set_membership() {
    let surrogate = Tag::String(JavaString(vec![0xD800]));
    let x = Tag::String("x".into());
    let original = [surrogate.clone(), Tag::Byte(7), x.clone()];
    let tags = borrow_entity_tags(&original);
    let reordered = [x.clone(), surrogate, x.clone()];
    let reordered_tags = borrow_entity_tags(&reordered);
    assert_eq!(tags, reordered_tags);
    assert_eq!(reordered_tags, tags);
    let expected: [&[u16]; 3] = [&[0x78], &[0xD800], &[0x78]];
    assert!(reordered_tags.iter_utf16().eq(expected));

    let subset = borrow_entity_tags(std::slice::from_ref(&x));
    assert_ne!(tags, subset);
    assert_ne!(subset, tags);
    assert_ne!(
        tags,
        borrow_entity_tags(&[Tag::String(JavaString(vec![0xD801])), x.clone()])
    );
    assert_ne!(
        tags,
        borrow_entity_tags(&[Tag::String("\u{fffd}".into()), x])
    );
}

#[cfg(test)]
#[test]
fn entity_tag_set_view_iterates_traversal_order_and_matches_the_saved_view() {
    let mut set = JavaHashSet::default();
    set.extend([JavaString(vec![0xD800]), JavaString::from("x")]);
    let view = EntityTags::from_set(&set);
    let traversal: Vec<&[u16]> = set.iter().map(|tag| tag.0.as_slice()).collect();
    assert_eq!(view.iter_utf16().collect::<Vec<_>>(), traversal);
    assert!(!view.is_empty() && EntityTags::from_set(&JavaHashSet::default()).is_empty());
    assert!(view.contains_utf16(&[0xD800]) && view.contains("x"));
    assert!(!view.contains_utf16(&[0xFFFD]) && !view.contains("\u{fffd}"));
    let saved = [
        Tag::String("x".into()),
        Tag::Byte(1),
        Tag::String(JavaString(vec![0xD800])),
    ];
    assert_eq!(view, borrow_entity_tags(&saved));
    assert_eq!(borrow_entity_tags(&saved), view);
    assert_ne!(view, borrow_entity_tags(&saved[..1]));
    assert_eq!(format!("{view:?}").matches('[').count(), 3);
}
