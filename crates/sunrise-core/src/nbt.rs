//! Java Edition NBT with lossless UTF-16 strings and 26.3 mixed-list wrappers.
use crate::{
    java_hash_map::{IntoIter, Iter, JavaHashMap, JavaKey},
    modified_utf8,
    random::java_string_hash,
};
use std::{
    cmp::Ordering,
    hash::{Hash, Hasher},
};

/// Java strings can contain unpaired surrogates, which Rust UTF-8 strings cannot.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JavaString(pub Vec<u16>);

impl From<&str> for JavaString {
    fn from(value: &str) -> Self {
        Self(value.encode_utf16().collect())
    }
}
/// Reuse a per-thread UTF-16 buffer so compound lookups allocate no key.
pub fn with_key<R>(key: &str, f: impl FnOnce(&JavaString) -> R) -> R {
    thread_local! {
        static KEY: std::cell::RefCell<JavaString> = Default::default();
    }
    KEY.with_borrow_mut(|units| {
        units.0.clear();
        units.0.extend(key.encode_utf16());
        f(units)
    })
}

impl JavaString {
    pub fn to_string(&self) -> Result<String, std::string::FromUtf16Error> {
        String::from_utf16(&self.0)
    }
    pub fn to_string_lossy(&self) -> String {
        String::from_utf16_lossy(&self.0)
    }
    /// Encoded byte length for Java's `DataOutput.writeUTF`, including each surrogate separately.
    pub fn modified_utf8_len(&self) -> usize {
        modified_utf8::encoded_len(&self.0)
    }
}

impl JavaKey for JavaString {
    fn java_hash(&self) -> i32 {
        java_string_hash(self.0.iter().copied())
    }

    fn comparable_compare(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }

    fn tie_break(&self, _other: &Self) -> Ordering {
        unreachable!("unequal strings are Comparable")
    }
}

impl std::borrow::Borrow<[u16]> for JavaString {
    fn borrow(&self) -> &[u16] {
        &self.0
    }
}

impl JavaKey for [u16] {
    fn java_hash(&self) -> i32 {
        java_string_hash(self.iter().copied())
    }

    fn comparable_compare(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }

    fn tie_break(&self, _other: &Self) -> Ordering {
        unreachable!("unequal strings are Comparable")
    }
}

/// `CompoundTag`'s Java HashMap, including collision, resize and tree-bin history.
/// Traversal depends on the map's history; equality and hashing do not. Rust
/// ownership cloning preserves this history; [`copy_tag`] performs Java's deep copy.
/// The header is allocated only on first insertion, keeping scalar/list Tags compact.
/// An emptied map retains its header and bucket capacity to preserve its history.
#[non_exhaustive]
#[derive(Default)]
pub struct Compound(Option<Box<JavaHashMap<JavaString, Tag>>>);

/// Allocation-free borrowed compound traversal, including the never-populated map.
pub struct CompoundIter<'a> {
    inner: Option<Iter<'a, JavaString, Tag>>,
}
impl<'a> Iterator for CompoundIter<'a> {
    type Item = (&'a JavaString, &'a Tag);
    fn next(&mut self) -> Option<Self::Item> {
        self.inner.as_mut()?.next()
    }
    fn fold<B, F: FnMut(B, Self::Item) -> B>(self, acc: B, f: F) -> B {
        match self.inner {
            Some(iter) => iter.fold(acc, f),
            None => acc,
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner
            .as_ref()
            .map_or((0, Some(0)), Iterator::size_hint)
    }
}
impl ExactSizeIterator for CompoundIter<'_> {}
impl std::iter::FusedIterator for CompoundIter<'_> {}

/// Owned traversal moves the existing slab's entries, without cloning keys.
pub struct CompoundIntoIter {
    inner: Option<IntoIter<JavaString, Tag>>,
}
impl Iterator for CompoundIntoIter {
    type Item = (JavaString, Tag);
    fn next(&mut self) -> Option<Self::Item> {
        self.inner.as_mut()?.next()
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner
            .as_ref()
            .map_or((0, Some(0)), Iterator::size_hint)
    }
}
impl ExactSizeIterator for CompoundIntoIter {}
impl std::iter::FusedIterator for CompoundIntoIter {}

/// An entry defers allocating a never-populated map until a value is inserted.
pub struct CompoundEntry<'a> {
    map: &'a mut Compound,
    key: JavaString,
}
impl<'a> CompoundEntry<'a> {
    pub fn or_insert(self, value: Tag) -> &'a mut Tag {
        self.or_insert_with(|| value)
    }
    pub fn or_insert_with(self, make: impl FnOnce() -> Tag) -> &'a mut Tag {
        if self.map.0.is_none() {
            let value = make();
            return self
                .map
                .0
                .insert(Box::new(JavaHashMap::default()))
                .entry(self.key)
                .or_insert(value);
        }
        self.map
            .0
            .as_deref_mut()
            .expect("allocated map")
            .entry(self.key)
            .or_insert_with(make)
    }
}

impl Compound {
    pub fn new() -> Self {
        Self::default()
    }
    /// `CompoundTag.shallowCopy` when the source is owned: rebuild the outer
    /// map at Java's copy-constructor capacity and move its values unchanged.
    /// Unlike [`copy_tag`], this preserves the history of every nested map.
    pub fn into_shallow_copy(self) -> Self {
        Self(
            self.0
                .filter(|map| !map.is_empty())
                .map(|map| Box::new(map.into_copy())),
        )
    }
    pub fn len(&self) -> usize {
        self.0.as_deref().map_or(0, JavaHashMap::len)
    }
    pub fn is_empty(&self) -> bool {
        self.0.as_deref().is_none_or(JavaHashMap::is_empty)
    }
    pub fn get(&self, key: &JavaString) -> Option<&Tag> {
        self.0.as_deref()?.get(key)
    }
    pub fn get_str(&self, key: &str) -> Option<&Tag> {
        with_key(key, |k| self.get(k))
    }
    pub fn get_mut(&mut self, key: &JavaString) -> Option<&mut Tag> {
        self.0.as_deref_mut()?.get_mut(key)
    }
    pub fn get_str_mut(&mut self, key: &str) -> Option<&mut Tag> {
        with_key(key, |k| self.get_mut(k))
    }
    pub fn contains_key(&self, key: &JavaString) -> bool {
        self.get(key).is_some()
    }
    pub fn insert(&mut self, key: JavaString, value: Tag) -> Option<Tag> {
        self.0
            .get_or_insert_with(|| Box::new(JavaHashMap::default()))
            .put(key, value)
    }
    pub fn remove(&mut self, key: &JavaString) -> Option<Tag> {
        self.0.as_deref_mut()?.remove(key)
    }
    pub fn remove_str(&mut self, key: &str) -> Option<Tag> {
        with_key(key, |k| self.remove(k))
    }
    pub fn clear(&mut self) {
        if let Some(map) = self.0.as_deref_mut() {
            map.clear();
        }
    }
    pub fn entry(&mut self, key: JavaString) -> CompoundEntry<'_> {
        CompoundEntry { map: self, key }
    }
    pub fn iter(&self) -> CompoundIter<'_> {
        CompoundIter {
            inner: self.0.as_deref().map(JavaHashMap::entries),
        }
    }
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &JavaString> {
        self.iter().map(|(key, _)| key)
    }
    pub fn values(&self) -> impl ExactSizeIterator<Item = &Tag> {
        self.iter().map(|(_, value)| value)
    }
    /// Mutate values in exact Java traversal order without allocating or cloning keys.
    pub fn for_each_mut(&mut self, visit: impl FnMut(&JavaString, &mut Tag)) {
        if let Some(map) = self.0.as_deref_mut() {
            map.for_each_mut(visit);
        }
    }
    pub fn into_values(self) -> impl ExactSizeIterator<Item = Tag> {
        self.into_iter().map(|(_, value)| value)
    }
    pub fn retain(&mut self, keep: impl FnMut(&JavaString, &mut Tag) -> bool) {
        if let Some(map) = self.0.as_deref_mut() {
            map.retain(keep); // ORDER: CompoundTag.tags
        }
    }
    /// Boxed header and map arrays only; key/value descendants are excluded.
    pub fn storage_bytes(&self) -> usize {
        self.0.as_deref().map_or(0, |map| {
            size_of::<JavaHashMap<JavaString, Tag>>().saturating_add(map.storage_bytes()) // ORDER: CompoundTag.tags
        })
    }
    fn clone_with(&self, mut clone_value: impl FnMut(&Tag) -> Tag) -> Self {
        Self(
            self.0
                .as_deref()
                .map(|map| Box::new(map.clone_with(&mut clone_value))),
        )
    }
    fn values_in_storage_order(&self) -> impl Iterator<Item = &Tag> {
        self.0
            .as_deref()
            .into_iter()
            .flat_map(JavaHashMap::values_in_storage_order)
    }
}
impl Clone for Compound {
    fn clone(&self) -> Self {
        self.clone_with(Clone::clone)
    }
}
impl std::fmt::Debug for Compound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}
impl PartialEq for Compound {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self
                .iter()
                .all(|(key, value)| other.get(key) == Some(value))
    }
}
impl Eq for Compound {}
impl Hash for Compound {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let sum = self.iter().fold(0u64, |sum, (key, value)| {
            let mut entry = std::collections::hash_map::DefaultHasher::new();
            key.hash(&mut entry);
            value.hash(&mut entry);
            sum.wrapping_add(entry.finish())
        });
        self.len().hash(state);
        sum.hash(state);
    }
}
impl Extend<(JavaString, Tag)> for Compound {
    fn extend<T: IntoIterator<Item = (JavaString, Tag)>>(&mut self, entries: T) {
        for (key, value) in entries {
            self.insert(key, value);
        }
    }
}
impl FromIterator<(JavaString, Tag)> for Compound {
    fn from_iter<T: IntoIterator<Item = (JavaString, Tag)>>(entries: T) -> Self {
        let mut entries = entries.into_iter();
        let Some((first_key, first_value)) = entries.next() else {
            return Self::new();
        };
        let (lower, upper) = entries.size_hint();
        let capacity = if upper == Some(lower) {
            lower.saturating_add(1)
        } else {
            0
        };
        let mut map = Box::new(JavaHashMap::with_reserved_nodes(capacity)); // ORDER: CompoundTag.tags
        map.put(first_key, first_value);
        for (key, value) in entries {
            map.put(key, value);
        }
        Self(Some(map))
    }
}
impl<const N: usize> From<[(JavaString, Tag); N]> for Compound {
    fn from(entries: [(JavaString, Tag); N]) -> Self {
        entries.into_iter().collect()
    }
}
impl IntoIterator for Compound {
    type Item = (JavaString, Tag);
    type IntoIter = CompoundIntoIter;
    fn into_iter(self) -> Self::IntoIter {
        CompoundIntoIter {
            inner: self.0.map(|map| (*map).into_iter()),
        }
    }
}
impl<'a> IntoIterator for &'a Compound {
    type Item = (&'a JavaString, &'a Tag);
    type IntoIter = CompoundIter<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
impl std::ops::Index<&JavaString> for Compound {
    type Output = Tag;
    fn index(&self, key: &JavaString) -> &Tag {
        self.get(key).expect("compound key exists")
    }
}

/// Float and double variants hold their IEEE bit patterns. Java's disk output
/// canonicalizes NaNs (`DataOutputStream.writeFloat`); its network output
/// keeps their bits (Netty's `ByteBuf.writeFloat`). Loading, like vanilla's
/// valueOf factories, normalizes negative zero to positive zero.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Tag {
    End,
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(u32),
    Double(u64),
    ByteArray(Vec<u8>),
    String(JavaString),
    List(Vec<Tag>),
    Compound(Compound),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    pub fn id(&self) -> u8 {
        match self {
            Self::End => 0,
            Self::Byte(_) => 1,
            Self::Short(_) => 2,
            Self::Int(_) => 3,
            Self::Long(_) => 4,
            Self::Float(_) => 5,
            Self::Double(_) => 6,
            Self::ByteArray(_) => 7,
            Self::String(_) => 8,
            Self::List(_) => 9,
            Self::Compound(_) => 10,
            Self::IntArray(_) => 11,
            Self::LongArray(_) => 12,
        }
    }
    pub fn get(&self, key: &str) -> Option<&Tag> {
        match self {
            Self::Compound(map) => map.get_str(key),
            _ => None,
        }
    }
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Tag> {
        match self {
            Self::Compound(map) => map.get_str_mut(key),
            _ => None,
        }
    }
    pub fn compound(entries: impl IntoIterator<Item = (impl Into<JavaString>, Tag)>) -> Self {
        Self::Compound(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }
}

/// Decode an NBT number as `NbtOps.getNumberValue` followed by Java's `Number.intValue`.
pub fn numeric_int(value: &Tag) -> Option<i32> {
    Some(match value {
        Tag::Byte(n) => i32::from(*n),
        Tag::Short(n) => i32::from(*n),
        Tag::Int(n) => *n,
        Tag::Long(n) => *n as i32,
        Tag::Float(n) => f32::from_bits(*n) as i32,
        Tag::Double(n) => f64::from_bits(*n) as i32,
        _ => return None,
    })
}

/// Stack-safe Rust ownership clone, preserving compound bucket and tree history.
pub fn clone_tag(root: &Tag) -> Tag {
    clone_tree(root, false)
}

/// `CompoundTag.copy` and `ListTag.copy`: recursively copy values, inserting
/// each compound's Java traversal into a fresh default-capacity HashMap.
pub fn copy_tag(root: &Tag) -> Tag {
    clone_tree(root, true)
}

fn clone_tree(root: &Tag, java_copy: bool) -> Tag {
    match root {
        Tag::List(values) if values.is_empty() => return root.clone(),
        Tag::Compound(values) if values.is_empty() => {
            return if java_copy {
                Tag::Compound(Compound::new())
            } else {
                root.clone()
            };
        }
        Tag::List(_) | Tag::Compound(_) => {}
        _ => return root.clone(),
    }
    enum Work<'a> {
        Enter(&'a Tag),
        List(usize),
        Compound(&'a Compound),
    }
    let mut work = vec![Work::Enter(root)];
    let mut done = Vec::new();
    while let Some(step) = work.pop() {
        match step {
            Work::Enter(Tag::List(values)) => {
                work.push(Work::List(values.len()));
                work.extend(values.iter().rev().map(Work::Enter));
            }
            Work::Enter(Tag::Compound(values)) => {
                work.push(Work::Compound(values));
                if java_copy {
                    work.extend(values.values().map(Work::Enter));
                } else {
                    work.extend(values.values_in_storage_order().map(Work::Enter));
                }
            }
            Work::Enter(
                value @ (Tag::End
                | Tag::Byte(_)
                | Tag::Short(_)
                | Tag::Int(_)
                | Tag::Long(_)
                | Tag::Float(_)
                | Tag::Double(_)
                | Tag::String(_)
                | Tag::ByteArray(_)
                | Tag::IntArray(_)
                | Tag::LongArray(_)),
            ) => done.push(value.clone()),
            Work::List(len) => {
                let values = done.split_off(done.len() - len);
                done.push(Tag::List(values));
            }
            Work::Compound(source) => {
                let start = done.len() - source.len();
                let mut children = done.drain(start..).rev();
                let copy = if java_copy {
                    source.keys().cloned().zip(children.by_ref()).collect()
                } else {
                    source.clone_with(|_| children.next().expect("cloned child"))
                };
                drop(children);
                done.push(Tag::Compound(copy));
            }
        }
    }
    done.pop().expect("one opaque root")
}

/// Release a boundary-owned tag without recursive list/compound drops.
pub fn discard_tag(root: Tag) {
    let mut pending: Vec<_> = match root {
        Tag::List(values) => values,
        Tag::Compound(values) => values.into_values().collect(),
        _ => return,
    };
    while let Some(tag) = pending.pop() {
        match tag {
            Tag::List(values) => pending.extend(values),
            Tag::Compound(values) => pending.extend(values.into_values()),
            _ => {}
        }
    }
}

// ListTag.identifyRawElementType and ListTag.wrapIfNeeded. Keep the writer
// and its depth preflight on the same list layout, including literal wrappers.
fn list_element_id(values: &[Tag]) -> u8 {
    let first = values.first().map_or(0, Tag::id);
    if values.iter().any(|v| v.id() != first) {
        10
    } else {
        first
    }
}

fn needs_list_wrapper(element_id: u8, value: &Tag) -> bool {
    element_id == 10
        && match value {
            Tag::Compound(c) => c.len() == 1 && c.contains_key(&JavaString::default()),
            _ => true,
        }
}

/// Whether the materialized tag's recursive lists and compounds fit the bound.
/// Scalars and primitive arrays consume no recursive nesting.
pub fn within_depth(root: &Tag, limit: usize) -> bool {
    fits_depth::<false>(root, limit)
}

/// Whether the lists and compounds emitted by the binary NBT writer fit the bound,
/// including synthetic list wrappers.
pub fn within_write_depth(root: &Tag, limit: usize) -> bool {
    fits_depth::<true>(root, limit)
}

fn fits_depth<const BINARY: bool>(root: &Tag, limit: usize) -> bool {
    match root {
        Tag::List(values) if values.is_empty() => return limit > 0,
        Tag::Compound(values) if values.is_empty() => return limit > 0,
        Tag::List(_) | Tag::Compound(_) => {}
        _ => return true,
    }
    let mut work = vec![(root, 0)];
    while let Some((tag, depth)) = work.pop() {
        match tag {
            Tag::List(values) => {
                if depth >= limit {
                    return false;
                }
                let element_id = if BINARY { list_element_id(values) } else { 0 };
                for value in values {
                    let wrapped = BINARY && needs_list_wrapper(element_id, value);
                    if wrapped && depth + 1 >= limit {
                        return false;
                    }
                    work.push((value, depth + 1 + usize::from(wrapped)));
                }
            }
            Tag::Compound(values) => {
                if depth >= limit {
                    return false;
                }
                work.extend(values.values().map(|v| (v, depth + 1)));
            }
            _ => {}
        }
    }
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedTag {
    pub name: JavaString,
    pub tag: Tag,
}

/// How deep the disk writer nests containers before it refuses, as a guard on its own
/// recursion and nothing else. Vanilla's `NbtIo.write` has no nesting limit: it writes a tree
/// deeper than `NbtAccounter.MAX_STACK_DEPTH` (512) and the later read fails with "depth > 512",
/// so a region write uses this bound where a read uses [`Limits::max_depth`].
pub const DISK_WRITE_NESTING_GUARD: usize = 2048;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_nodes: usize,
    pub max_depth: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            max_nodes: 1_000_000,
            max_depth: 512,
        }
    }
}
impl Limits {
    /// Vanilla's bounded network NBT policy, including the minimum per-tag heap charge.
    pub const fn network() -> Self {
        Self {
            max_bytes: 2_097_152,
            max_nodes: 2_097_152 / 8,
            max_depth: 512,
        }
    }

    /// Vanilla `NbtAccounter.unlimitedHeap()`: no effective NBT byte or node quota,
    /// but at most 512 nested list and compound tags.
    pub const fn unlimited_heap() -> Self {
        Self {
            max_bytes: usize::MAX,
            max_nodes: usize::MAX,
            max_depth: 512,
        }
    }

    /// The prepared per-state block tables (`cached-collision.nbt`,
    /// `block-properties.nbt`, ...): trusted files with a row per block
    /// state, which content mods' states grow past the default caps
    /// (vanilla's 35,723 states fill about a tenth of these; ATM10's ported
    /// mods, 193,762 states, about half).
    pub fn tables() -> Self {
        Self {
            max_bytes: 1 << 30,
            max_nodes: 128_000_000,
            max_depth: 512,
        }
    }

    /// Chunks, entities, POI and the world's `.dat` files: vanilla reads and
    /// writes them with `NbtAccounter.unlimitedHeap()` (`NbtIo.read`), so a
    /// chunk past the default node cap (a few thousand full containers) still
    /// loads. The byte cap stays as the only guard on the decompressed data.
    pub fn saved() -> Self {
        Self {
            max_bytes: 1 << 30,
            max_nodes: usize::MAX,
            max_depth: 512,
        }
    }

    /// Structure templates (`structure/*.nbt`): vanilla reads them with
    /// `NbtAccounter.unlimitedHeap()` (TemplateSource.readStructure), and
    /// mods ship templates past the default node cap (YUNG's Better Ocean
    /// Monuments' start piece, 115x64x126 blocks, holds millions of tags).
    /// The byte cap stays as the only guard on the decompressed file.
    pub fn templates() -> Self {
        Self {
            max_bytes: 1 << 28,
            max_nodes: usize::MAX,
            max_depth: 512,
        }
    }
}

/// A compound entry that [`read_named_bounded`] reads under a budget of its own, without
/// changing the limits of the rest of the file: the entry keyed `key` directly inside a
/// compound reached from the root by one of the key paths in `parents`.
#[derive(Clone, Copy, Debug)]
pub struct Bounded {
    /// The key paths from the root to each compound that holds the entry, at most
    /// [`MAX_BOUNDED_PARENTS`]. `&["a", "b"]` is the root's `a`, then its `b`.
    pub parents: &'static [&'static [&'static str]],
    /// The entry's key.
    pub key: &'static str,
    /// The most bytes its payload may take.
    pub max_bytes: usize,
    /// The most compound and list levels its payload may hold, itself included.
    pub max_depth: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub offset: usize,
    pub reason: &'static str,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NBT at byte {}: {}", self.offset, self.reason)
    }
}
impl std::error::Error for Error {}

/// Hands a streamed list's elements to the caller one at a time (see
/// [`read_named_streaming`]).
type Visit<'s> = &'s mut dyn FnMut(&mut ListElements<'_, '_, '_>) -> Result<(), Error>;

mod packed;
#[doc(hidden)]
pub use packed::{pack_network, unpack_network};

/// Outputs of the same decoder. The tape retains compound entries in insertion
/// order; the tree output inserts them immediately and also supports disk quotas.
trait DecodeOutput {
    type Value;
    type List;
    type Map;
    type Key;

    fn scalar(&mut self, offset: usize, wire: &[u8], value: Tag) -> Self::Value;
    fn array(&mut self, kind: ArrayKind, offset: usize, bytes: &[u8]) -> Self::Value;
    fn list(&mut self, offset: usize, len: usize) -> Self::List;
    fn push(&mut self, list: &mut Self::List, value: Self::Value);
    fn end_list(&mut self, list: Self::List) -> Self::Value;
    fn compound(&mut self) -> Self::Map;
    fn contains(&self, map: &Self::Map, key: &JavaString) -> bool;
    fn key(&mut self, offset: usize, wire: &[u8], key: JavaString) -> Self::Key;
    fn insert(&mut self, map: &mut Self::Map, key: Self::Key, value: Self::Value) -> bool;
    fn end_compound(&mut self, map: Self::Map) -> Self::Value;
}

#[derive(Clone, Copy)]
enum ArrayKind {
    Byte,
    Int,
    Long,
}

impl ArrayKind {
    fn width(self) -> usize {
        match self {
            Self::Byte => 1,
            Self::Int => 4,
            Self::Long => 8,
        }
    }

    fn tag(self, bytes: &[u8], native: bool) -> Tag {
        match self {
            Self::Byte => Tag::ByteArray(bytes.to_vec()),
            Self::Int => Tag::IntArray(
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&word| {
                        if native {
                            i32::from_ne_bytes(word)
                        } else {
                            i32::from_be_bytes(word)
                        }
                    })
                    .collect(),
            ),
            Self::Long => Tag::LongArray(
                bytes
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|&word| {
                        if native {
                            i64::from_ne_bytes(word)
                        } else {
                            i64::from_be_bytes(word)
                        }
                    })
                    .collect(),
            ),
        }
    }
}

struct Tree;

impl DecodeOutput for Tree {
    type Value = Tag;
    type List = Vec<Tag>;
    type Map = Compound;
    type Key = JavaString;

    fn scalar(&mut self, _: usize, _: &[u8], value: Tag) -> Tag {
        match value {
            Tag::Float(bits) => float_tag(bits),
            Tag::Double(bits) => double_tag(bits),
            value => value,
        }
    }
    fn array(&mut self, kind: ArrayKind, _: usize, bytes: &[u8]) -> Tag {
        kind.tag(bytes, false)
    }
    fn list(&mut self, _: usize, len: usize) -> Vec<Tag> {
        Vec::with_capacity(len)
    }
    fn push(&mut self, list: &mut Vec<Tag>, value: Tag) {
        list.push(unwrap_list_element(value));
    }
    fn end_list(&mut self, list: Vec<Tag>) -> Tag {
        Tag::List(list)
    }
    fn compound(&mut self) -> Compound {
        Compound::new()
    }
    fn contains(&self, map: &Compound, key: &JavaString) -> bool {
        map.contains_key(key)
    }
    fn key(&mut self, _: usize, _: &[u8], key: JavaString) -> JavaString {
        key
    }
    fn insert(&mut self, map: &mut Compound, key: JavaString, value: Tag) -> bool {
        map.insert(key, value).is_none()
    }
    fn end_compound(&mut self, map: Compound) -> Tag {
        Tag::Compound(map)
    }
}

fn float_tag(bits: u32) -> Tag {
    Tag::Float(if f32::from_bits(bits) == 0.0 { 0 } else { bits })
}

fn double_tag(bits: u64) -> Tag {
    Tag::Double(if f64::from_bits(bits) == 0.0 { 0 } else { bits })
}

/// ListTag.addAndUnwrap checks the final map after any duplicate keys.
fn unwrap_list_element(mut value: Tag) -> Tag {
    if let Tag::Compound(map) = &mut value
        && map.len() == 1
        && let Some(inner) = map.remove(&JavaString::default())
    {
        return inner;
    }
    value
}

struct Reader<'a, 's> {
    bytes: &'a [u8],
    offset: usize,
    limits: Limits,
    nodes: usize,
    heap: Option<(u64, u64)>,
    /// Lists with this key in the root compound or in a compound directly
    /// under it are streamed to the visitor instead of kept.
    stream: Option<(&'s str, Visit<'s>)>,
    /// Entries read under their own budget (see [`read_named_bounded`]).
    bounded: Option<Bounded>,
    /// Inside a bounded entry, where a repeated key is an error.
    strict: bool,
    /// The [`Bounded::parents`] paths (one bit each) that lead to the compound about to be
    /// read, at its depth.
    entering: u32,
    /// Bounded entries left out.
    rejected: usize,
}
impl<'a> Reader<'a, '_> {
    // Vanilla 26.3 NbtAccounter.accountBytes; disabled for existing disk readers.
    fn charge(&mut self, bytes: u64) -> Result<(), Error> {
        if let Some((used, quota)) = self.heap {
            let next = used
                .checked_add(bytes)
                .filter(|&n| n <= quota)
                .ok_or_else(|| self.error("heap quota exceeded"))?;
            self.heap = Some((next, quota));
        }
        Ok(())
    }
    fn error(&self, reason: &'static str) -> Error {
        Error {
            offset: self.offset,
            reason,
        }
    }
    fn take(&mut self, len: usize) -> Result<&'a [u8], Error> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or_else(|| self.error("length overflow"))?;
        if end > self.limits.max_bytes {
            return Err(self.error("byte limit exceeded"));
        }
        let value = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| self.error("truncated input"))?;
        self.offset = end;
        Ok(value)
    }
    fn number<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        Ok(self.take(N)?.try_into().unwrap())
    }
    fn byte(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    fn count(&mut self, element_bytes: usize) -> Result<usize, Error> {
        let count = i32::from_be_bytes(self.number()?);
        if count < 0 {
            return Err(self.error("negative collection length"));
        }
        let count = count as usize;
        let size = count
            .checked_mul(element_bytes)
            .ok_or_else(|| self.error("length overflow"))?;
        if size > self.bytes.len().saturating_sub(self.offset)
            || size > self.limits.max_bytes.saturating_sub(self.offset)
        {
            return Err(self.error("collection exceeds available bytes"));
        }
        Ok(count)
    }
    fn string(&mut self) -> Result<JavaString, Error> {
        let len = u16::from_be_bytes(self.number()?) as usize;
        let bytes = self.take(len)?;
        modified_utf8(bytes).ok_or_else(|| self.error("invalid Java modified UTF-8"))
    }
    /// `StringTag.skipString`: vanilla skips a file root's name unread, so a
    /// name that isn't modified UTF-8 is read as empty rather than refused.
    fn root_name(&mut self) -> Result<JavaString, Error> {
        let len = u16::from_be_bytes(self.number()?) as usize;
        Ok(modified_utf8(self.take(len)?).unwrap_or_default())
    }
    fn entry(&mut self, id: u8, depth: usize) -> Result<(), Error> {
        if self.nodes >= self.limits.max_nodes {
            return Err(self.error("node limit exceeded"));
        }
        self.nodes += 1;
        if matches!(id, 9 | 10) && depth >= self.limits.max_depth {
            return Err(self.error("depth limit exceeded"));
        }
        self.charge(match id {
            0 => 8,
            1 => 9,
            2 => 10,
            3 | 5 => 12,
            4 | 6 => 16,
            7 | 11 | 12 => 24,
            8 | 9 => 36,
            10 => 48,
            _ => 0,
        })?;
        Ok(())
    }
    fn list_header(&mut self) -> Result<(u8, usize), Error> {
        let element_id = self.byte()?;
        let len = self.count(0)?;
        if len > 0 && (element_id == 0 || element_id > 12) {
            return Err(self.error("invalid list element type"));
        }
        if len > self.limits.max_nodes.saturating_sub(self.nodes) {
            return Err(self.error("node limit exceeded"));
        }
        self.list_fits(element_id, len)?;
        Ok((element_id, len))
    }
    fn payload(&mut self, id: u8, depth: usize) -> Result<Tag, Error> {
        self.decode(id, depth, &mut Tree)
    }
    fn decode<O: DecodeOutput>(
        &mut self,
        id: u8,
        depth: usize,
        output: &mut O,
    ) -> Result<O::Value, Error> {
        self.entry(id, depth)?;
        match id {
            9 => self.list_payload(depth, output),
            10 => self.compound_payload(depth, output),
            7 => self.array_payload(ArrayKind::Byte, output),
            11 => self.array_payload(ArrayKind::Int, output),
            12 => self.array_payload(ArrayKind::Long, output),
            _ => self.scalar_payload(id, output),
        }
    }
    // Scalar temporaries must not occupy every recursive container frame.
    fn scalar_payload<O: DecodeOutput>(
        &mut self,
        id: u8,
        output: &mut O,
    ) -> Result<O::Value, Error> {
        let offset = self.offset;
        let tag = match id {
            0 => Tag::End,
            1 => Tag::Byte(self.byte()? as i8),
            2 => Tag::Short(i16::from_be_bytes(self.number()?)),
            3 => Tag::Int(i32::from_be_bytes(self.number()?)),
            4 => Tag::Long(i64::from_be_bytes(self.number()?)),
            5 => Tag::Float(u32::from_be_bytes(self.number()?)),
            6 => Tag::Double(u64::from_be_bytes(self.number()?)),
            8 => {
                let value = self.string()?;
                self.charge(2 * value.0.len() as u64)?;
                Tag::String(value)
            }
            _ => return Err(self.error("unknown tag type")),
        };
        Ok(output.scalar(offset, &self.bytes[offset..self.offset], tag))
    }
    fn array_payload<O: DecodeOutput>(
        &mut self,
        kind: ArrayKind,
        output: &mut O,
    ) -> Result<O::Value, Error> {
        let width = kind.width();
        let bytes = self.count(width)? * width;
        self.charge(bytes as u64)?;
        let offset = self.offset;
        Ok(output.array(kind, offset, self.take(bytes)?))
    }
    fn list_payload<O: DecodeOutput>(
        &mut self,
        depth: usize,
        output: &mut O,
    ) -> Result<O::Value, Error> {
        let (element_id, len) = self.list_header()?;
        self.charge(4 * len as u64)?;
        let mut values = output.list(self.offset - 4, len);
        for _ in 0..len {
            let value = self.decode(element_id, depth + 1, output)?;
            output.push(&mut values, value);
        }
        Ok(output.end_list(values))
    }
    fn compound_payload<O: DecodeOutput>(
        &mut self,
        depth: usize,
        output: &mut O,
    ) -> Result<O::Value, Error> {
        let paths = std::mem::take(&mut self.entering);
        let parent = self.holds_bounded(paths, depth);
        let mut map = output.compound();
        loop {
            let id = self.byte()?;
            if id == 0 {
                break;
            }
            let offset = self.offset;
            let name = self.string()?;
            let wire = &self.bytes[offset..self.offset];
            self.charge(28 + 2 * name.0.len() as u64)?;
            if self.strict && output.contains(&map, &name) {
                return Err(self.error("duplicate key"));
            }
            let (key, value) = if id == 9 && depth <= 1 && self.streams(&name) {
                let value = self.stream_list(depth + 1)?;
                (output.key(offset, wire, name), output.scalar(0, &[], value))
            } else if parent && !self.strict && self.bounds(&name) {
                match self.bounded_payload(id, depth + 1)? {
                    Some(value) => (output.key(offset, wire, name), output.scalar(0, &[], value)),
                    None => continue,
                }
            } else {
                self.entering = if id == 10 && !self.strict {
                    self.descend(paths, depth, &name)
                } else {
                    0
                };
                let key = output.key(offset, wire, name);
                (key, self.decode(id, depth + 1, output)?)
            };
            // Java maps retain the last duplicate key and charge new entries only.
            if output.insert(&mut map, key, value) {
                self.charge(36)?;
            }
        }
        Ok(output.end_compound(map))
    }
    fn bounds(&self, name: &JavaString) -> bool {
        self.bounded.is_some_and(|b| is_key(name, b.key))
    }
    /// The `paths` that end at the compound at `depth`, so its [`Bounded::key`] is bounded.
    fn holds_bounded(&self, paths: u32, depth: usize) -> bool {
        self.parent_paths(paths)
            .any(|(_, path)| path.len() == depth)
    }
    /// The `paths` that lead on from the compound at `depth` through its child `name`.
    fn descend(&self, paths: u32, depth: usize, name: &JavaString) -> u32 {
        self.parent_paths(paths)
            .filter(|(_, path)| path.get(depth).is_some_and(|key| is_key(name, key)))
            .fold(0, |next, (i, _)| next | 1 << i)
    }
    /// The [`Bounded::parents`] paths whose bits are set in `paths`, with their indices.
    fn parent_paths(&self, paths: u32) -> impl Iterator<Item = (usize, &'static [&'static str])> {
        let parents = self.bounded.map_or(&[][..], |b| b.parents);
        let parents = &parents[..parents.len().min(MAX_BOUNDED_PARENTS)];
        (0..parents.len())
            .filter(move |i| paths & (1 << i) != 0)
            .map(move |i| (i, parents[i]))
    }
    /// Whether `len` elements of type `element_id` can fit in what is left of the input and of
    /// the byte limit, each taking at least its type's smallest payload.
    fn list_fits(&self, element_id: u8, len: usize) -> Result<(), Error> {
        let least = match element_id {
            1 | 10 => 1,
            2 | 8 => 2,
            3 | 5 | 7 | 11 | 12 => 4,
            4 | 6 => 8,
            9 => 5,
            _ => 0,
        };
        let needs = len.saturating_mul(least);
        if needs > self.bytes.len().saturating_sub(self.offset) {
            return Err(self.error("truncated list"));
        }
        if needs > self.limits.max_bytes.saturating_sub(self.offset) {
            return Err(self.error("byte limit exceeded"));
        }
        Ok(())
    }
    /// A bounded entry's payload, or `None` when it passes its budget or repeats a key: it is
    /// then read past without being built, under the file's own limits, so input the plain
    /// reader refuses is still refused.
    fn bounded_payload(&mut self, id: u8, depth: usize) -> Result<Option<Tag>, Error> {
        let bounded = self.bounded.expect("bounds() checked it");
        let (start, nodes, outer) = (self.offset, self.nodes, self.limits);
        self.limits.max_bytes = outer.max_bytes.min(start.saturating_add(bounded.max_bytes));
        self.limits.max_depth = outer.max_depth.min(depth.saturating_add(bounded.max_depth));
        self.strict = true;
        let read = self.payload(id, depth);
        (self.limits, self.strict) = (outer, false);
        if let Ok(tag) = read {
            return Ok(Some(tag));
        }
        (self.offset, self.nodes) = (start, nodes);
        self.skip(id, depth)?;
        self.rejected += 1;
        Ok(None)
    }
    /// Reads past a payload without building it, with the checks [`Self::payload`] makes.
    fn skip(&mut self, id: u8, depth: usize) -> Result<(), Error> {
        if self.nodes >= self.limits.max_nodes {
            return Err(self.error("node limit exceeded"));
        }
        self.nodes += 1;
        if matches!(id, 9 | 10) && depth >= self.limits.max_depth {
            return Err(self.error("depth limit exceeded"));
        }
        match id {
            0 => {}
            1 => drop(self.take(1)?),
            2 => drop(self.take(2)?),
            3 | 5 => drop(self.take(4)?),
            4 | 6 => drop(self.take(8)?),
            7 | 11 | 12 => {
                let width = match id {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                };
                let len = self.count(width)?;
                self.take(len * width)?;
            }
            8 => drop(self.string()?),
            9 => {
                let element_id = self.byte()?;
                let len = self.count(0)?;
                if len > 0 && (element_id == 0 || element_id > 12) {
                    return Err(self.error("invalid list element type"));
                }
                self.list_fits(element_id, len)?;
                for _ in 0..len {
                    self.skip(element_id, depth + 1)?;
                }
            }
            10 => loop {
                let id = self.byte()?;
                if id == 0 {
                    break;
                }
                self.string()?;
                self.skip(id, depth + 1)?;
            },
            _ => return Err(self.error("unknown tag type")),
        }
        Ok(())
    }
    fn streams(&self, name: &JavaString) -> bool {
        self.stream
            .as_ref()
            .is_some_and(|(key, _)| name.0.iter().copied().eq(key.encode_utf16()))
    }
    /// A list's payload handed to the visitor element by element; the tree
    /// keeps it empty. Elements the visitor leaves are read and dropped.
    fn stream_list(&mut self, depth: usize) -> Result<Tag, Error> {
        if self.nodes >= self.limits.max_nodes {
            return Err(self.error("node limit exceeded"));
        }
        self.nodes += 1;
        if depth >= self.limits.max_depth {
            return Err(self.error("depth limit exceeded"));
        }
        let element_id = self.byte()?;
        let len = self.count(0)?;
        if len > 0 && (element_id == 0 || element_id > 12) {
            return Err(self.error("invalid list element type"));
        }
        if len > self.bytes.len().saturating_sub(self.offset) {
            return Err(self.error("truncated list"));
        }
        let (key, visit) = self.stream.take().expect("streams() checked the visitor");
        let mut elements = ListElements {
            reader: self,
            element_id,
            depth: depth + 1,
            len,
            left: len,
        };
        let rest = visit(&mut elements).and_then(|()| {
            while elements.next_element()?.is_some() {}
            Ok(())
        });
        self.stream = Some((key, visit));
        rest.map(|()| Tag::List(Vec::new()))
    }
}

/// The elements of a list [`read_named_streaming`] streams, read one at a
/// time.
pub struct ListElements<'r, 'a, 's> {
    reader: &'r mut Reader<'a, 's>,
    element_id: u8,
    depth: usize,
    len: usize,
    left: usize,
}
impl ListElements<'_, '_, '_> {
    /// The list's length, as its header gives it.
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// The next element, unwrapped as [`read_named`] unwraps mixed-list
    /// elements; `None` past the last.
    pub fn next_element(&mut self) -> Result<Option<Tag>, Error> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        let value = self.reader.payload(self.element_id, self.depth)?;
        Ok(Some(unwrap_list_element(value)))
    }
    /// An error at the current position in the input.
    pub fn error(&self, reason: &'static str) -> Error {
        self.reader.error(reason)
    }
}

fn is_key(name: &JavaString, key: &str) -> bool {
    name.0.iter().copied().eq(key.encode_utf16())
}

/// `DataInput.readUTF`'s decoding; `None` for bytes that aren't modified UTF-8.
fn modified_utf8(bytes: &[u8]) -> Option<JavaString> {
    modified_utf8::decode(bytes).map(JavaString)
}

/// Read a file root (type, modified-UTF name, payload), returning bytes consumed.
pub fn read_named(bytes: &[u8], limits: Limits) -> Result<(NamedTag, usize), Error> {
    read_named_with_heap(bytes, limits, None)
}

/// [`read_named`] under a vanilla `NbtAccounter` heap quota: `quota` is in
/// its estimated heap bytes, not encoded bytes (the root name is not charged).
pub fn read_named_quota(
    bytes: &[u8],
    limits: Limits,
    quota: u64,
) -> Result<(NamedTag, usize), Error> {
    read_named_with_heap(bytes, limits, Some(quota))
}

fn read_named_with_heap(
    bytes: &[u8],
    limits: Limits,
    quota: Option<u64>,
) -> Result<(NamedTag, usize), Error> {
    let mut reader = Reader {
        bytes,
        offset: 0,
        limits,
        nodes: 0,
        heap: quota.map(|quota| (0, quota)),
        stream: None,
        bounded: None,
        strict: false,
        entering: 0,
        rejected: 0,
    };
    let id = reader.byte()?;
    let name = if id == 0 {
        JavaString::default()
    } else {
        reader.root_name()?
    };
    let tag = reader.payload(id, 0)?;
    Ok((NamedTag { name, tag }, reader.offset))
}

/// [`read_named`], except that the entry keyed `bounded.key` in each of the compounds
/// `bounded.parents` names is read under that budget and may repeat no key inside it. An
/// entry that passes its budget or repeats a key is read past without being built and left
/// out of its compound; the third value counts those. The rest of the file reads as
/// [`read_named`] reads it.
/// The most [`Bounded::parents`] paths; later ones are ignored.
pub const MAX_BOUNDED_PARENTS: usize = 31;

pub fn read_named_bounded(
    bytes: &[u8],
    limits: Limits,
    bounded: Bounded,
) -> Result<(NamedTag, usize, usize), Error> {
    let mut reader = Reader {
        bytes,
        offset: 0,
        limits,
        nodes: 0,
        heap: None,
        stream: None,
        bounded: Some(bounded),
        strict: false,
        entering: (1u32 << bounded.parents.len().min(MAX_BOUNDED_PARENTS)) - 1,
        rejected: 0,
    };
    let id = reader.byte()?;
    let name = if id == 0 {
        JavaString::default()
    } else {
        reader.root_name()?
    };
    let tag = reader.payload(id, 0)?;
    Ok((NamedTag { name, tag }, reader.offset, reader.rejected))
}

/// [`read_named`], except that lists keyed `key` in the root compound or in
/// a compound directly under it are not kept: `visit` reads each one's
/// elements as they come, and the tree holds it as an empty list. Per-state
/// tables check hundreds of thousands of state identities this way without
/// holding them as a tree (crate::registry::BlockTableFile).
pub fn read_named_streaming(
    bytes: &[u8],
    limits: Limits,
    key: &str,
    visit: &mut dyn FnMut(&mut ListElements<'_, '_, '_>) -> Result<(), Error>,
) -> Result<(NamedTag, usize), Error> {
    let mut reader = Reader {
        bytes,
        offset: 0,
        limits,
        nodes: 0,
        heap: None,
        stream: Some((key, visit)),
        bounded: None,
        strict: false,
        entering: 0,
        rejected: 0,
    };
    let id = reader.byte()?;
    let name = if id == 0 {
        JavaString::default()
    } else {
        reader.root_name()?
    };
    let tag = reader.payload(id, 0)?;
    Ok((NamedTag { name, tag }, reader.offset))
}

/// Read a network root (type and payload, without the file name field).
pub fn read_network(bytes: &[u8], limits: Limits) -> Result<(Tag, usize), Error> {
    read_network_with_reader(&mut network_reader(bytes, limits), &mut Tree)
}

fn network_reader(bytes: &[u8], limits: Limits) -> Reader<'_, 'static> {
    Reader {
        bytes,
        offset: 0,
        limits,
        nodes: 0,
        heap: None,
        stream: None,
        bounded: None,
        strict: false,
        entering: 0,
        rejected: 0,
    }
}

fn read_network_with_reader<O: DecodeOutput>(
    reader: &mut Reader<'_, '_>,
    output: &mut O,
) -> Result<(O::Value, usize), Error> {
    let id = reader.byte()?;
    // NbtIo.readAnyTag returns End directly without loading its payload.
    let tag = if id == 0 {
        output.scalar(1, &[], Tag::End)
    } else {
        reader.decode(id, 0, output)?
    };
    Ok((tag, reader.offset))
}

struct Writer {
    bytes: Vec<u8>,
    limits: Limits,
    nodes: usize,
    /// `NbtIo.StringFallbackDataOutput`, the disk writer's: a string too long
    /// for modified UTF-8 is written empty and the rest of the tree goes on.
    /// shortcut: vanilla also logs "Failed to write NBT String"; this crate has no logger.
    empty_long_strings: bool,
    /// `DataOutputStream.writeFloat`/`writeDouble` (`floatToIntBits`): a NaN
    /// is written as the canonical one. The network writer keeps its bits.
    canonical_nan: bool,
    /// Measure instead of write: nothing is stored, and the heap a reader's `NbtAccounter`
    /// would charge for the tree is summed against this quota (`(used, quota)`), through the
    /// same charges [`Reader::entry`] and its payload readers make.
    measure: Option<(u64, u64)>,
}
impl Writer {
    fn error(&self, reason: &'static str) -> Error {
        Error {
            offset: self.bytes.len(),
            reason,
        }
    }
    fn charge(&mut self, bytes: u64) -> Result<(), Error> {
        if let Some((used, quota)) = self.measure {
            let next = used
                .checked_add(bytes)
                .filter(|&n| n <= quota)
                .ok_or_else(|| self.error("heap quota exceeded"))?;
            self.measure = Some((next, quota));
        }
        Ok(())
    }
    fn put(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if self.measure.is_some() {
            return Ok(());
        }
        if bytes.len() > self.limits.max_bytes.saturating_sub(self.bytes.len()) {
            return Err(self.error("byte limit exceeded"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
    fn count(&mut self, len: usize) -> Result<(), Error> {
        let len = i32::try_from(len).map_err(|_| self.error("collection too long"))?;
        self.put(&len.to_be_bytes())
    }
    fn string(&mut self, string: &JavaString) -> Result<(), Error> {
        let len = modified_utf8::encoded_len(&string.0);
        let Ok(prefix) = u16::try_from(len) else {
            if self.empty_long_strings {
                return self.put(&0u16.to_be_bytes());
            }
            return Err(self.error("modified UTF-8 exceeds 65535 bytes"));
        };
        self.put(&prefix.to_be_bytes())?;
        if self.measure.is_some() {
            return Ok(());
        }
        let room = self.limits.max_bytes.saturating_sub(self.bytes.len());
        if len > room {
            // Where writing one unit at a time stops: at the first unit that doesn't fit.
            return Err(Error {
                offset: self.bytes.len() + modified_utf8::fitting_len(&string.0, room),
                reason: "byte limit exceeded",
            });
        }
        modified_utf8::encode(&string.0, len, &mut self.bytes);
        Ok(())
    }
    // Only the containers recurse: the entry checks and the leaf arms stay out of the
    // recursive frame, so a tree at the depth limit fits the writer threads' stacks.
    fn payload(&mut self, tag: &Tag, depth: usize) -> Result<(), Error> {
        self.enter(tag, depth)?;
        match tag {
            Tag::List(values) => {
                if values.iter().any(|v| matches!(v, Tag::End)) {
                    return Err(self.error("End cannot be a list element"));
                }
                let element_id = list_element_id(values);
                self.put(&[element_id])?;
                self.count(values.len())?;
                self.charge(4 * values.len() as u64)?;
                for value in values {
                    if needs_list_wrapper(element_id, value) {
                        // Emit one synthetic compound layer without cloning the tree.
                        if depth + 1 >= self.limits.max_depth {
                            return Err(self.error("depth limit exceeded"));
                        }
                        if self.nodes >= self.limits.max_nodes {
                            return Err(self.error("node limit exceeded"));
                        }
                        self.nodes += 1;
                        // The reader's synthetic compound: its entry, one empty key and the
                        // insert of the wrapped value.
                        self.charge(48 + 28)?;
                        self.put(&[value.id()])?;
                        self.string(&JavaString::default())?;
                        self.payload(value, depth + 2)?;
                        self.charge(36)?;
                        self.put(&[0])?;
                    } else {
                        self.payload(value, depth + 1)?;
                    }
                }
            }
            Tag::Compound(values) => {
                for (name, value) in values {
                    if matches!(value, Tag::End) {
                        return Err(self.error("End cannot be a named value"));
                    }
                    self.put(&[value.id()])?;
                    self.string(name)?;
                    self.charge(28 + 2 * name.0.len() as u64)?;
                    self.payload(value, depth + 1)?;
                    self.charge(36)?;
                }
                self.put(&[0])?;
            }
            _ => self.leaf(tag)?,
        }
        Ok(())
    }
    #[inline(never)]
    fn enter(&mut self, tag: &Tag, depth: usize) -> Result<(), Error> {
        if self.nodes >= self.limits.max_nodes {
            return Err(self.error("node limit exceeded"));
        }
        self.nodes += 1;
        if matches!(tag, Tag::List(_) | Tag::Compound(_)) && depth >= self.limits.max_depth {
            return Err(self.error("depth limit exceeded"));
        }
        self.charge(match tag {
            Tag::End => 8,
            Tag::Byte(_) => 9,
            Tag::Short(_) => 10,
            Tag::Int(_) | Tag::Float(_) => 12,
            Tag::Long(_) | Tag::Double(_) => 16,
            Tag::ByteArray(_) | Tag::IntArray(_) | Tag::LongArray(_) => 24,
            Tag::String(_) | Tag::List(_) => 36,
            Tag::Compound(_) => 48,
        })
    }
    #[inline(never)]
    fn leaf(&mut self, tag: &Tag) -> Result<(), Error> {
        match tag {
            Tag::End => {}
            Tag::Byte(v) => self.put(&[*v as u8])?,
            Tag::Short(v) => self.put(&v.to_be_bytes())?,
            Tag::Int(v) => self.put(&v.to_be_bytes())?,
            Tag::Long(v) => self.put(&v.to_be_bytes())?,
            Tag::Float(v) => self.put(
                &if self.canonical_nan && f32::from_bits(*v).is_nan() {
                    0x7fc0_0000_u32
                } else {
                    *v
                }
                .to_be_bytes(),
            )?,
            Tag::Double(v) => self.put(
                &if self.canonical_nan && f64::from_bits(*v).is_nan() {
                    0x7ff8_0000_0000_0000_u64
                } else {
                    *v
                }
                .to_be_bytes(),
            )?,
            Tag::ByteArray(v) => {
                self.charge(v.len() as u64)?;
                self.count(v.len())?;
                self.put(v)?;
            }
            Tag::String(v) => {
                self.charge(2 * v.0.len() as u64)?;
                self.string(v)?
            }
            Tag::IntArray(v) => {
                self.charge(4 * v.len() as u64)?;
                self.count(v.len())?;
                for item in v {
                    self.put(&item.to_be_bytes())?;
                }
            }
            Tag::LongArray(v) => {
                self.charge(8 * v.len() as u64)?;
                self.count(v.len())?;
                for item in v {
                    self.put(&item.to_be_bytes())?;
                }
            }
            Tag::List(_) | Tag::Compound(_) => unreachable!("containers are written by payload"),
        }
        Ok(())
    }
}

/// `NbtIo.write`: a file root. A string too long for modified UTF-8 is
/// written empty, as vanilla's disk writer does; [`write_network`] refuses it.
pub fn write_named(root: &NamedTag, limits: Limits) -> Result<Vec<u8>, Error> {
    write_named_parts(&root.name, &root.tag, limits)
}

fn write_named_parts(name: &JavaString, tag: &Tag, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut writer = Writer {
        bytes: Vec::new(),
        limits,
        nodes: 0,
        empty_long_strings: true,
        canonical_nan: true,
        measure: None,
    };
    writer.put(&[tag.id()])?;
    if tag.id() != 0 {
        writer.string(name)?;
    }
    writer.payload(tag, 0)?;
    Ok(writer.bytes)
}

pub fn write_network(tag: &Tag, limits: Limits) -> Result<Vec<u8>, Error> {
    let mut writer = Writer {
        bytes: Vec::new(),
        limits,
        nodes: 0,
        empty_long_strings: false,
        canonical_nan: false,
        measure: None,
    };
    writer.put(&[tag.id()])?;
    writer.payload(tag, 0)?;
    Ok(writer.bytes)
}

/// Whether [`write_network`]'s bytes for `tag` would read back under a heap `quota`
/// ([`Tag::from_network_bytes`]'s accounting) without refusing: one walk of the tree, with no
/// bytes written and no second tree built. Refuses what the writer refuses (depth, a string
/// past modified UTF-8's 65535 bytes).
pub fn network_heap_within(tag: &Tag, quota: u64) -> Result<(), Error> {
    let mut writer = Writer {
        bytes: Vec::new(),
        limits: Limits {
            max_bytes: usize::MAX,
            max_nodes: usize::MAX,
            max_depth: 512,
        },
        nodes: 0,
        empty_long_strings: false,
        canonical_nan: false,
        // The root End is read without a charge.
        measure: Some((0, quota)),
    };
    if matches!(tag, Tag::End) {
        return Ok(());
    }
    writer.payload(tag, 0)
}

/// Validate an opaque native component against network limits and a stable disk round trip.
pub fn validate_component_value(value: &Tag) -> Result<(), String> {
    if matches!(value, Tag::End) {
        return Err("a component value cannot be NBT End".into());
    }
    let network = Limits::network();
    let bytes = write_network(
        value,
        Limits {
            max_bytes: network.max_bytes,
            ..Limits::default()
        },
    )
    .map_err(|error| format!("NBT: {error}"))?;
    read_network(&bytes, network).map_err(|error| format!("NBT: {error}"))?;
    let limits = Limits {
        max_bytes: network.max_bytes + 2,
        ..Limits::default()
    };
    // Disk NBT canonicalizes NaNs and normalizes negative zero when read.
    let saved = write_named_parts(&JavaString::default(), value, limits)
        .map_err(|error| error.to_string())?;
    let (loaded, _) = read_named(&saved, limits).map_err(|error| error.to_string())?;
    if loaded.tag != *value {
        return Err("component value changes on save and reload".into());
    }
    Ok(())
}

/// `NbtUtils.compareNbt(expected, actual, true)`.
pub fn compare_nbt(expected: &Tag, actual: Option<&Tag>) -> bool {
    let Some(actual) = actual else { return false };
    if std::mem::discriminant(expected) != std::mem::discriminant(actual) {
        return false;
    }
    match (expected, actual) {
        (Tag::Compound(e), Tag::Compound(a)) => {
            a.len() >= e.len() && e.iter().all(|(k, v)| compare_nbt(v, a.get(k)))
        }
        (Tag::List(e), Tag::List(a)) => {
            if e.is_empty() {
                return a.is_empty();
            }
            a.len() >= e.len() && e.iter().all(|x| a.iter().any(|y| compare_nbt(x, Some(y))))
        }
        _ => expected == actual,
    }
}

/// Run the next recursive step over a materialized tree without a binary-read depth limit.
#[doc(hidden)]
pub fn with_tree_stack<T>(step: impl FnOnce() -> T) -> T {
    stacker::maybe_grow(64 * 1024, 1024 * 1024, step)
}

#[path = "nbt_snbt.rs"]
mod snbt;
pub use snbt::{
    SnbtError, parse_snbt, parse_snbt_argument, parse_snbt_utf16, snbt_suggestions, snbt_whitespace,
};

/// A tag as its network NBT bytes (`write_network`); a
/// tag past the default limits is refused, with the reason.
impl TryFrom<&Tag> for Vec<u8> {
    type Error = Error;
    fn try_from(tag: &Tag) -> Result<Self, Error> {
        write_network(tag, Limits::default())
    }
}

/// A tag read from its network NBT bytes (`read_network`).
impl TryFrom<Vec<u8>> for Tag {
    type Error = Error;
    fn try_from(bytes: Vec<u8>) -> Result<Self, Error> {
        read_network(&bytes, Limits::default()).map(|(tag, _)| tag)
    }
}

impl From<&Compound> for Tag {
    fn from(compound: &Compound) -> Self {
        Tag::Compound(compound.clone())
    }
}

/// The compound a compound tag holds; any other tag is refused as itself.
impl TryFrom<Tag> for Compound {
    type Error = Tag;
    fn try_from(tag: Tag) -> Result<Self, Tag> {
        match tag {
            Tag::Compound(compound) => Ok(compound),
            tag => Err(tag),
        }
    }
}

/// Vanilla 26.3 NbtAccounter.defaultQuota, used by ByteBufCodecs.TAG.
pub const NETWORK_NBT_QUOTA: u64 = 2_097_152;

impl Tag {
    /// Encode a nameless network root. End (also vanilla's null marker) is `[0]`.
    /// Uses the engine's network writer, preserving NaN bits; refuses depth over
    /// 512 and strings whose modified UTF-8 exceeds 65535 bytes.
    /// Vanilla applies heap quotas when reading, not writing.
    pub fn to_network_bytes(&self) -> Result<Vec<u8>, Error> {
        write_network(
            self,
            Limits {
                max_bytes: usize::MAX,
                max_nodes: usize::MAX,
                max_depth: 512,
            },
        )
    }

    /// Decode one nameless network root and return its consumed byte count.
    /// Trailing bytes remain unread. `None` uses vanilla's 2 MiB heap quota;
    /// `Some(quota)` supplies a caller quota in NbtAccounter bytes, not encoded
    /// bytes. Container nesting is limited to 512. End represents vanilla null.
    /// Malformed input, quota exhaustion and excessive depth return an Error.
    pub fn from_network_bytes(bytes: &[u8], quota: Option<u64>) -> Result<(Self, usize), Error> {
        read_network_accounted(bytes, quota.unwrap_or(NETWORK_NBT_QUOTA), 512)
    }
}

/// `NbtIo.readAnyTag` with `new NbtAccounter(quota, max_depth)`: one nameless
/// network root and its consumed byte count, charging the heap as
/// `NbtAccounter.accountBytes` does and nesting at most `max_depth` lists and
/// compounds (`NbtAccounter.pushDepth`). Trailing bytes stay unread; `End` is
/// vanilla's null.
pub fn read_network_accounted(
    bytes: &[u8],
    quota: u64,
    max_depth: usize,
) -> Result<(Tag, usize), Error> {
    let mut reader = Reader {
        bytes,
        offset: 0,
        limits: Limits {
            max_bytes: usize::MAX,
            max_nodes: usize::MAX,
            max_depth,
        },
        nodes: 0,
        heap: Some((0, quota)),
        stream: None,
        bounded: None,
        strict: false,
        entering: 0,
        rejected: 0,
    };
    read_network_with_reader(&mut reader, &mut Tree)
}

#[cfg(test)]
#[path = "nbt_network_tests.rs"]
mod network_tests;

/// A read position in a file's bytes for readers that decode a known layout
/// without building a `Tag` tree (structure templates). Each method runs what
/// the tree reader runs for the tags it reads, so a streamed read accepts
/// and rejects the same bytes as [`read_named`]; the caller walks the root
/// compound key by key and reads each value's payload in file order.
pub struct Cursor<'a> {
    reader: Reader<'a, 'static>,
}

/// A compound key read by [`Cursor::next_key`]. ASCII names (every name a
/// template uses) are compared as the file's bytes, so no key allocates;
/// other names go through the decoded string, so an overlong-encoded name
/// matches the keys [`read_named`] would match.
pub struct Key<'a> {
    bytes: &'a [u8],
    decoded: Option<JavaString>,
}
impl Key<'_> {
    pub fn is(&self, name: &str) -> bool {
        match &self.decoded {
            None => self.bytes == name.as_bytes(),
            Some(key) => with_key(name, |wanted| key == wanted),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

impl<'a> Cursor<'a> {
    /// The root of a file; `None` when it is not a compound (its payload is
    /// still read and checked, as [`read_named`] does).
    pub fn file(bytes: &'a [u8], limits: Limits) -> Result<Option<Self>, Error> {
        let mut reader = Reader {
            bytes,
            offset: 0,
            limits,
            nodes: 0,
            stream: None,
            heap: None,
            bounded: None,
            strict: false,
            entering: 0,
            rejected: 0,
        };
        let id = reader.byte()?;
        if id == 0 {
            reader.payload(id, 0)?;
            return Ok(None);
        }
        reader.root_name()?;
        if id != 10 {
            reader.payload(id, 0)?;
            return Ok(None);
        }
        let mut cursor = Self { reader };
        cursor.reader.entry(10, 0)?;
        Ok(Some(cursor))
    }
    /// The next key of the open compound and its value's tag type, `None` at
    /// the compound's end; the payload that follows is the caller's to read.
    pub fn next_key(&mut self) -> Result<Option<(Key<'a>, u8)>, Error> {
        let id = self.reader.byte()?;
        if id == 0 {
            return Ok(None);
        }
        let len = u16::from_be_bytes(self.reader.number()?) as usize;
        let bytes = self.reader.take(len)?;
        let decoded = if bytes.is_ascii() {
            None
        } else {
            Some(
                modified_utf8(bytes)
                    .ok_or_else(|| self.reader.error("invalid Java modified UTF-8"))?,
            )
        };
        Ok(Some((Key { bytes, decoded }, id)))
    }
    /// A whole tag payload, using the tree reader.
    pub fn tag(&mut self, id: u8, depth: usize) -> Result<Tag, Error> {
        self.reader.payload(id, depth)
    }
    /// A list element, unwrapped as `ListTag.addAndUnwrap` unwraps
    /// it: a compound with a single empty-named member is that member.
    pub fn element(&mut self, id: u8, depth: usize) -> Result<Tag, Error> {
        let mut value = self.reader.payload(id, depth)?;
        if let Tag::Compound(map) = &mut value
            && map.len() == 1
            && map.contains_key(&JavaString::default())
        {
            value = map.remove(&JavaString::default()).unwrap();
        }
        Ok(value)
    }
    /// A compound tag's entry checks (the caller saw type 10), then its keys.
    pub fn compound(&mut self, depth: usize) -> Result<(), Error> {
        self.reader.entry(10, depth)
    }
    /// A list tag's entry and header (the caller saw type 9).
    pub fn list(&mut self, depth: usize) -> Result<(u8, usize), Error> {
        self.reader.entry(9, depth)?;
        self.reader.list_header()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn collecting_into_a_compound_keeps_insertion_order_whatever_the_size_hint() {
        let entries =
            || (0..40).map(|i| (JavaString::from(format!("key{i}").as_str()), Tag::Int(i)));
        let mut inserted = Compound::new();
        for (key, value) in entries() {
            inserted.insert(key, value);
        }
        let order = |map: &Compound| map.keys().map(|key| key.0.clone()).collect::<Vec<_>>();
        // `entries()` reports an exact size; the filter reports only an upper bound.
        let exact: Compound = entries().collect();
        let inexact: Compound = entries().filter(|_| true).collect();
        assert_eq!(order(&exact), order(&inserted));
        assert_eq!(order(&inexact), order(&inserted));
    }

    #[test]
    fn compound_collision_history_survives_snbt_binary_and_copies() {
        // Java String.hashCode("Aa") == String.hashCode("BB") == 2112.
        // Replacement stays in place; removing and reinserting moves the key.
        let Tag::Compound(mut parsed) = parse_snbt("{BB:1,Aa:2,BB:3}").unwrap().0 else {
            panic!("compound");
        };
        let order = |map: &Compound| map.keys().map(|key| key.0.clone()).collect::<Vec<_>>();
        assert_eq!(order(&parsed), [vec![66, 66], vec![65, 97]]);
        assert_eq!(parsed.get_str("BB"), Some(&Tag::Int(3)));
        let Tag::Compound(copied) = clone_tag(&Tag::Compound(parsed.clone())) else {
            panic!("compound");
        };
        assert_eq!(order(&copied), [vec![66, 66], vec![65, 97]]);
        let wire = [
            10, 3, 0, 2, 66, 66, 0, 0, 0, 3, 3, 0, 2, 65, 97, 0, 0, 0, 2, 0,
        ];
        assert_eq!(
            write_network(&Tag::Compound(parsed.clone()), Limits::default()).unwrap(),
            wire
        );
        let (Tag::Compound(decoded), used) = read_network(&wire, Limits::default()).unwrap() else {
            panic!("compound");
        };
        assert_eq!(used, wire.len());
        assert_eq!(order(&decoded), [vec![66, 66], vec![65, 97]]);
        assert_eq!(parsed.remove_str("BB"), Some(Tag::Int(3)));
        parsed.insert("BB".into(), Tag::Int(3));
        assert_eq!(order(&parsed), [vec![65, 97], vec![66, 66]]);
        assert_eq!(parsed, decoded);
        let mut set = std::collections::HashSet::new();
        set.insert(Tag::Compound(parsed));
        set.insert(Tag::Compound(decoded));
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn compound_resize_uses_the_java_runtime_bucket_split_golden() {
        // Java 25's distinct-hash resize fixture, using one-unit Strings
        // (whose hashes equal those UTF-16 units).
        let hashes = [1, 17, 33, 49, 0, 16, 2, 18, 34, 3, 35, 4, 20];
        let mut map = Compound::new();
        for id in [5, 1, 4, 0, 7, 3, 6, 2, 12, 8, 10, 9] {
            map.insert(JavaString(vec![hashes[id]]), Tag::Int(id as i32));
        }
        assert_eq!(
            map.values().cloned().collect::<Vec<_>>(),
            [5, 4, 1, 0, 3, 2, 7, 6, 8, 10, 9, 12].map(Tag::Int),
        );
        map.insert(JavaString(vec![4]), Tag::Int(11));
        assert_eq!(
            map.into_values().collect::<Vec<_>>(),
            [4, 0, 2, 6, 8, 10, 9, 11, 5, 1, 3, 7, 12].map(Tag::Int),
        );
    }

    #[test]
    fn compound_keeps_unpaired_utf16_keys_distinct_and_lossless() {
        let high = JavaString(vec![0xd800]);
        let low = JavaString(vec![0xdc00]);
        let replacement = JavaString(vec![0xfffd]);
        let map = Compound::from([
            (high.clone(), Tag::Int(1)),
            (low.clone(), Tag::Int(2)),
            (replacement.clone(), Tag::Int(3)),
        ]);
        assert_eq!(map.get(&high), Some(&Tag::Int(1)));
        assert_eq!(map.get(&low), Some(&Tag::Int(2)));
        assert_eq!(map.get(&replacement), Some(&Tag::Int(3)));
        let bytes = write_network(&Tag::Compound(map), Limits::default()).unwrap();
        let (Tag::Compound(decoded), _) = read_network(&bytes, Limits::default()).unwrap() else {
            panic!("compound");
        };
        assert_eq!(decoded.get(&high), Some(&Tag::Int(1)));
        assert_eq!(decoded.get(&low), Some(&Tag::Int(2)));
        assert_eq!(decoded.get(&replacement), Some(&Tag::Int(3)));
    }

    /// SnbtGrammar: a compound, list or typed array may end with one comma; a
    /// comma alone or two in a row are errors.
    #[test]
    fn snbt_takes_one_trailing_comma() {
        let parse = |s: &str| parse_snbt(s).map(|(t, _)| t);
        assert_eq!(parse("{a:1b,}"), parse("{a:1b}"));
        assert_eq!(parse("[1, 2 ,]"), parse("[1,2]"));
        assert_eq!(parse("[I;1,2,]"), parse("[I;1,2]"));
        assert_eq!(parse("{a:[{},],}"), parse("{a:[{}]}"));
        for bad in ["{,}", "[,]", "[I;,]", "{a:1b,,}", "[1,,2]", "[1,,]"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
    /// `NbtIo.write` (`StringFallbackDataOutput`) writes a string too long for
    /// modified UTF-8 empty and goes on (#5064); the network writer refuses
    /// it. Vanilla 26.3's bytes for `{s: 32768 x U+0000}` (65536 encoded).
    #[test]
    fn the_disk_writer_empties_a_string_too_long_for_modified_utf8() {
        let long = Tag::String(JavaString(vec![0; 32768]));
        let root = NamedTag {
            name: "".into(),
            tag: Tag::compound([("s", long.clone())]),
        };
        assert_eq!(
            write_named(&root, Limits::saved()).unwrap(),
            [0x0a, 0, 0, 0x08, 0, 1, b's', 0, 0, 0]
        );
        assert!(write_network(&root.tag, Limits::saved()).is_err());
        // The rest of the tree is kept.
        let root = NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("before", Tag::String("kept".into())),
                ("long", long),
                ("after", Tag::Int(7)),
            ]),
        };
        let bytes = write_named(&root, Limits::saved()).unwrap();
        let back = read_named(&bytes, Limits::saved()).unwrap().0.tag;
        assert_eq!(back.get("before"), Some(&Tag::String("kept".into())));
        assert_eq!(back.get("long"), Some(&Tag::String("".into())));
        assert_eq!(back.get("after"), Some(&Tag::Int(7)));
    }
    /// `NbtIo.readUnnamedTag` skips the root's name unread
    /// (`StringTag.skipString`), so a name that isn't modified UTF-8 still
    /// loads (#5064). Vanilla 26.3 reads these bytes the same way.
    #[test]
    fn a_root_name_that_is_not_modified_utf8_is_skipped() {
        let hex = |s: &str| -> Vec<u8> {
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect()
        };
        let (root, used) = read_named(&hex("0a0002ffff00"), Limits::saved()).unwrap();
        assert_eq!((root.tag, used), (Tag::Compound(Compound::new()), 6));
        let (root, _) = read_named(&hex("0a0002ffff030001780000000700"), Limits::saved()).unwrap();
        assert_eq!(root.tag, Tag::compound([("x", Tag::Int(7))]));
        assert_eq!(
            read_named(&hex("0a00047465737400"), Limits::saved())
                .unwrap()
                .0
                .name,
            "test".into()
        );
        // A name cut short, or a key inside that isn't modified UTF-8, still fails.
        assert!(read_named(&hex("0a0009ff"), Limits::saved()).is_err());
        assert!(read_named(&hex("0a000003000278ff0000000700"), Limits::saved()).is_err());
    }
    #[test]
    fn streamed_lists_reach_the_visitor_and_stay_empty_in_the_tree() {
        let list = |n: i32| Tag::List((0..n).map(Tag::Int).collect());
        let root = NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("states", list(3)),
                ("inner", Tag::compound([("states", list(2))])),
                (
                    "deep",
                    Tag::compound([("inner", Tag::compound([("states", list(1))]))]),
                ),
                ("other", list(4)),
            ]),
        };
        let bytes = write_named(&root, Limits::default()).unwrap();
        let mut seen = Vec::new();
        let (read, used) = read_named_streaming(&bytes, Limits::default(), "states", &mut |l| {
            let mut values = vec![l.len() as i32];
            // Elements left unread are skipped.
            if let Some(Tag::Int(v)) = l.next_element()? {
                values.push(v);
            }
            seen.push(values);
            Ok(())
        })
        .unwrap();
        assert_eq!(used, bytes.len());
        // Compounds are written in key order: `inner` before `states`.
        assert_eq!(seen, [vec![2, 0], vec![3, 0]]);
        assert_eq!(read.tag.get("states"), Some(&Tag::List(Vec::new())));
        assert_eq!(
            read.tag.get("inner").unwrap().get("states"),
            Some(&Tag::List(Vec::new()))
        );
        // Only the root and its direct children stream.
        assert_eq!(read.tag.get("deep"), root.tag.get("deep"));
        assert_eq!(read.tag.get("other"), root.tag.get("other"));
        // A visitor's error stops the read.
        let failed = read_named_streaming(&bytes, Limits::default(), "states", &mut |l| {
            Err(l.error("refused"))
        });
        assert_eq!(failed.unwrap_err().reason, "refused");
    }
    #[test]
    fn wire_node_budget_includes_mixed_list_wrappers() {
        let tag = Tag::List(vec![Tag::Int(1), Tag::Byte(2)]);
        let limits = Limits {
            max_nodes: 5,
            ..Limits::default()
        };
        let bytes = write_network(&tag, limits).unwrap();
        assert_eq!(read_network(&bytes, limits).unwrap().0, tag);
        let limits = Limits {
            max_nodes: 4,
            ..limits
        };
        assert!(write_network(&tag, limits).is_err());
        assert!(read_network(&bytes, limits).is_err());
    }
    #[test]
    fn templates_read_past_the_default_node_cap() {
        // A big mod template (YUNG's monument start) holds more tags than the
        // default cap; vanilla reads templates with an unlimited accounter.
        let root = NamedTag {
            name: JavaString::default(),
            tag: Tag::compound([("blocks", Tag::List(vec![Tag::Byte(1); 1_000_001]))]),
        };
        let bytes = write_named(&root, Limits::templates()).unwrap();
        assert!(read_named(&bytes, Limits::default()).is_err());
        assert_eq!(read_named(&bytes, Limits::templates()).unwrap().0, root);
    }
    #[test]
    fn depth_boundary_and_every_truncated_prefix() {
        let mut tag = Tag::Int(1);
        for _ in 0..512 {
            tag = Tag::List(vec![tag]);
        }
        let bytes = write_network(&tag, Limits::default()).unwrap();
        assert_eq!(read_network(&bytes, Limits::default()).unwrap().0, tag);
        tag = Tag::List(vec![tag]);
        assert!(write_network(&tag, Limits::default()).is_err());
        let deeper = write_network(
            &tag,
            Limits {
                max_depth: 513,
                ..Limits::default()
            },
        )
        .unwrap();
        assert!(read_network(&deeper, Limits::default()).is_err());
        let short = Tag::compound([(
            "list",
            Tag::List(vec![Tag::Long(42), Tag::ByteArray(vec![1, 2, 3])]),
        )]);
        let bytes = write_network(&short, Limits::default()).unwrap();
        for end in 0..bytes.len() {
            assert!(read_network(&bytes[..end], Limits::default()).is_err());
        }
    }
    #[test]
    fn modified_utf_and_mixed_lists_preserve_java_values() {
        let tag = Tag::List(vec![
            Tag::Int(3),
            Tag::String(JavaString(vec![0, 0xd800, 0xdc00, 0xdfff])),
            Tag::compound([("", Tag::Int(9))]),
            Tag::compound([("x", Tag::Byte(1))]),
        ]);
        let data = write_network(&tag, Limits::default()).unwrap();
        assert_eq!(data[1], 10);
        assert_eq!(
            read_network(&data, Limits::default()).unwrap(),
            (tag, data.len())
        );
    }
    /// Modified UTF-8 one unit at a time, as `DataOutputStream.writeUTF` does.
    fn utf_units(units: &[u16]) -> Vec<u8> {
        let mut out = Vec::new();
        for &c in units {
            match c {
                1..=127 => out.push(c as u8),
                0..=2047 => out.extend([0xc0 | (c >> 6) as u8, 0x80 | (c & 63) as u8]),
                _ => out.extend([
                    0xe0 | (c >> 12) as u8,
                    0x80 | ((c >> 6) & 63) as u8,
                    0x80 | (c & 63) as u8,
                ]),
            }
        }
        out
    }
    /// The one-byte strings read and written whole come out as the others:
    /// ASCII, a zero unit (two bytes), units past ASCII, alone and mixed; and
    /// a string one byte over the byte limit fails where it always failed.
    #[test]
    fn ascii_strings_read_and_write_as_every_other_string() {
        let strings: Vec<Vec<u16>> = vec![
            vec![],
            "minecraft:stone".encode_utf16().collect(),
            vec![0],
            vec![b'a'.into(), 0, b'b'.into()],
            vec![127, 128, 0x7ff, 0x800, 0xffff],
            "caf\u{e9}".encode_utf16().collect(),
            vec![0xd800, b'x'.into()],
            (0..3000).map(|i| 1 + (i % 127) as u16).collect(),
        ];
        for units in strings {
            let string = JavaString(units.clone());
            let encoded = utf_units(&units);
            assert_eq!(modified_utf8(&encoded), Some(string.clone()));
            let mut expected = vec![8, 0, 0];
            expected.extend((encoded.len() as u16).to_be_bytes());
            expected.extend(&encoded);
            let root = NamedTag {
                name: JavaString::default(),
                tag: Tag::String(string),
            };
            assert_eq!(write_named(&root, Limits::default()).unwrap(), expected);
            assert_eq!(read_named(&expected, Limits::default()).unwrap().0, root);
            // One byte short: the error is at the last write, a unit (or the
            // length of an empty string) that no longer fits.
            let last = units.last().map_or(2, |&c| utf_units(&[c]).len());
            let limits = Limits {
                max_bytes: expected.len() - 1,
                ..Limits::default()
            };
            let e = write_named(&root, limits).unwrap_err();
            assert_eq!(e.offset, expected.len() - last, "{units:?}");
        }
    }
    #[test]
    fn malformed_lengths_truncation_limits_and_utf_are_rejected() {
        for data in [
            &[7, 0xff, 0xff, 0xff, 0xff][..],
            &[9, 0, 0, 0, 0, 1],
            &[8, 0, 1, 0xc0],
            &[13],
            &[4, 0],
        ] {
            assert!(read_network(data, Limits::default()).is_err());
        }
        let tag = Tag::List(vec![Tag::List(vec![Tag::Int(1)])]);
        let bytes = write_network(&tag, Limits::default()).unwrap();
        assert!(
            read_network(
                &bytes,
                Limits {
                    max_depth: 1,
                    ..Limits::default()
                }
            )
            .is_err()
        );
        assert!(
            read_network(
                &bytes,
                Limits {
                    max_nodes: 2,
                    ..Limits::default()
                }
            )
            .is_err()
        );
        assert!(
            read_network(
                &bytes,
                Limits {
                    max_bytes: bytes.len() - 1,
                    ..Limits::default()
                }
            )
            .is_err()
        );
        assert!(
            write_network(&Tag::String(JavaString(vec![0; 32768])), Limits::default()).is_err()
        );
    }
    #[test]
    fn duplicate_keys_last_wins_and_nan_output_is_canonical_on_disk() {
        let bytes = [10, 1, 0, 1, b'x', 1, 1, 0, 1, b'x', 2, 0];
        assert_eq!(
            read_network(&bytes, Limits::default()).unwrap().0.get("x"),
            Some(&Tag::Byte(2))
        );
        // Vanilla 26.3 (#5064): `FriendlyByteBuf.writeNbt` keeps a NaN's bits,
        // `NbtIo.write` writes the canonical NaN.
        let nan = |bits: u32| NamedTag {
            name: "".into(),
            tag: Tag::compound([("v", Tag::Float(bits))]),
        };
        assert_eq!(
            write_network(&Tag::Float(0xff80_0001), Limits::default()).unwrap(),
            [5, 0xff, 0x80, 0, 1]
        );
        assert_eq!(
            write_network(&Tag::Double(0x7ff0_0000_0000_0001), Limits::default()).unwrap(),
            [6, 0x7f, 0xf0, 0, 0, 0, 0, 0, 1]
        );
        assert_eq!(
            write_named(&nan(0x7f80_0001), Limits::default()).unwrap(),
            [10, 0, 0, 5, 0, 1, b'v', 0x7f, 0xc0, 0, 0, 0]
        );
        assert_eq!(
            write_network(&Tag::Double((-0.0_f64).to_bits()), Limits::default()).unwrap()[1],
            0x80
        );
    }
    /// A NaN read from the network goes back out with its bits (#308 item 4).
    /// Expected bytes from vanilla 26.3.
    #[test]
    fn a_network_nan_round_trips_with_its_bits() {
        for bytes in [
            // FriendlyByteBuf.readNbt then writeNbt on FloatTag NaN 0x7f800001
            &[5, 0x7f, 0x80, 0, 1][..],
            // FriendlyByteBuf.readNbt then writeNbt on DoubleTag NaN 0xfff0000000000001
            &[6, 0xff, 0xf0, 0, 0, 0, 0, 0, 1],
        ] {
            let tag = read_network(bytes, Limits::default()).unwrap().0;
            assert_eq!(write_network(&tag, Limits::default()).unwrap(), bytes);
        }
    }
    #[test]
    fn snbt_parses_typed_values() {
        let text = "{a:1b,b:[I;1,2],c:'x y',d:[{e:2.5f}],f:true,g:id}";
        let (tag, used) = parse_snbt(&format!("{text}rest")).unwrap();
        assert_eq!(used, text.len());
        assert_eq!(tag.get("a"), Some(&Tag::Byte(1)));
        assert_eq!(tag.get("b"), Some(&Tag::IntArray(vec![1, 2])));
        assert_eq!(tag.get("c"), Some(&Tag::String("x y".into())));
        assert_eq!(tag.get("f"), Some(&Tag::Byte(1)));
        assert_eq!(tag.get("g"), Some(&Tag::String("id".into())));
        let Some(Tag::List(d)) = tag.get("d") else {
            panic!()
        };
        assert_eq!(d[0].get("e"), Some(&Tag::Float(2.5f32.to_bits())));
    }
    #[test]
    fn snbt_nesting_is_bounded() {
        let nest = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        assert!(parse_snbt(&nest(512)).is_ok());
        assert!(parse_snbt(&nest(513)).is_err());
        // Far past any limit it errs instead of overflowing the stack.
        assert!(parse_snbt(&nest(100_000)).is_err());
    }
    #[test]
    fn snbt_bare_words_stay_strings() {
        for word in ["nan", "NaN", "inf", "infd", "NaNf", "Infinityd", "nand"] {
            assert_eq!(
                parse_snbt(word).unwrap().0,
                Tag::String(JavaString::from(word)),
                "{word}"
            );
        }
        assert_eq!(
            parse_snbt("1e5").unwrap().0,
            Tag::Double(100000f64.to_bits())
        );
        assert_eq!(parse_snbt("1.5f").unwrap().0, Tag::Float(1.5f32.to_bits()));
        assert_eq!(parse_snbt("3b").unwrap().0, Tag::Byte(3));
        assert_eq!(parse_snbt("-2L").unwrap().0, Tag::Long(-2));
    }

    /// A bounded entry with a key twice or past its budget is left out unbuilt; the rest of
    /// the file, the same key under another parent or a parent of the same name deeper down,
    /// and the input read plainly are as before.
    #[test]
    fn a_bounded_entry_over_its_budget_or_with_a_repeated_key_is_left_out() {
        let budget = Bounded {
            parents: &[&["p"]],
            key: "b",
            max_bytes: 16,
            max_depth: 1,
        };
        let key = |out: &mut Vec<u8>, id: u8, name: &str| {
            out.push(id);
            out.extend((name.len() as u16).to_be_bytes());
            out.extend(name.as_bytes());
        };
        // {<parent>:{a:1b, b:<b>, c:3b}}
        let file = |parent: &str, b: &dyn Fn(&mut Vec<u8>)| {
            let mut out = vec![10, 0, 0];
            key(&mut out, 10, parent);
            key(&mut out, 1, "a");
            out.push(1);
            b(&mut out);
            key(&mut out, 1, "c");
            out.extend([3, 0, 0]);
            out
        };
        let twice = |out: &mut Vec<u8>| {
            key(out, 10, "b");
            out.extend([1, 0, 1, b'x', 1, 1, 0, 1, b'x', 2, 0]);
        };
        let big = |out: &mut Vec<u8>| {
            key(out, 7, "b");
            out.extend(20i32.to_be_bytes());
            out.extend([0; 20]);
        };
        // A list whose count the whole file could hold, but its budget cannot.
        let long_list = |out: &mut Vec<u8>| {
            key(out, 9, "b");
            out.push(1);
            out.extend(64i32.to_be_bytes());
            out.extend([0; 64]);
        };
        for b in [&twice as &dyn Fn(&mut Vec<u8>), &big, &long_list] {
            let raw = file("p", b);
            let (named, used, rejected) =
                read_named_bounded(&raw, Limits::default(), budget).unwrap();
            assert_eq!((used, rejected), (raw.len(), 1));
            let p = named.tag.get("p").unwrap();
            assert_eq!(p.get("b"), None);
            assert_eq!(
                (p.get("a"), p.get("c")),
                (Some(&Tag::Byte(1)), Some(&Tag::Byte(3)))
            );
            assert!(read_named_bounded(&raw[..raw.len() - 3], Limits::default(), budget).is_err());
        }
        let elsewhere = file("q", &twice);
        let (named, _, rejected) =
            read_named_bounded(&elsewhere, Limits::default(), budget).unwrap();
        let (plain, _) = read_named(&elsewhere, Limits::default()).unwrap();
        assert_eq!(
            (named, rejected),
            (plain.clone(), 0),
            "another parent's `b` reads as before"
        );
        let x = plain
            .tag
            .get("q")
            .and_then(|q| q.get("b"))
            .and_then(|b| b.get("x"));
        assert_eq!(x, Some(&Tag::Byte(2)), "Java keeps the last");
        // {q:{p:{b:{x:1b, x:2b}}}}: a `p` below the root is not the path's `p`.
        let mut nested = vec![10, 0, 0];
        key(&mut nested, 10, "q");
        nested.extend(&file("p", &twice)[3..]);
        nested.push(0);
        let (named, _, rejected) = read_named_bounded(&nested, Limits::default(), budget).unwrap();
        let (plain, _) = read_named(&nested, Limits::default()).unwrap();
        assert_eq!(
            (named, rejected),
            (plain, 0),
            "only the root's `p` is bounded"
        );
    }

    #[test]
    fn string_tree_bins_and_ordered_mutation_match_java25_runtime() {
        // Independent Temurin 25.0.5+8 HashMap<String, Integer> oracle.
        let keys = [
            "AaAaAaAa", "AaAaAaBB", "AaAaBBAa", "AaAaBBBB", "AaBBAaAa", "AaBBAaBB", "AaBBBBAa",
            "AaBBBBBB", "BBAaAaAa", "BBAaAaBB", "BBAaBBAa", "BBAaBBBB", "BBBBAaAa", "BBBBAaBB",
            "BBBBBBAa", "BBBBBBBB",
        ];
        let mut map = Compound::new();
        let order = |map: &Compound| {
            map.keys()
                .map(|key| key.to_string().unwrap())
                .collect::<Vec<_>>()
                .join(",")
        };
        for (i, key) in keys.into_iter().enumerate() {
            map.insert(key.into(), Tag::Int(i as i32));
            match i + 1 {
                11 => assert_eq!(
                    order(&map),
                    "AaAaBBBB,AaAaAaAa,AaAaAaBB,AaAaBBAa,AaBBAaAa,AaBBAaBB,AaBBBBAa,AaBBBBBB,BBAaAaAa,BBAaAaBB,BBAaBBAa"
                ),
                12 => assert_eq!(
                    order(&map),
                    "AaAaBBBB,AaAaAaAa,AaAaAaBB,AaAaBBAa,AaBBAaAa,AaBBAaBB,AaBBBBAa,AaBBBBBB,BBAaAaAa,BBAaAaBB,BBAaBBAa,BBAaBBBB"
                ),
                _ => {}
            }
        }
        assert_eq!(
            order(&map),
            "AaAaBBBB,AaAaAaAa,AaAaAaBB,AaAaBBAa,AaBBAaAa,AaBBAaBB,AaBBBBAa,AaBBBBBB,BBAaAaAa,BBAaAaBB,BBAaBBAa,BBAaBBBB,BBBBAaAa,BBBBAaBB,BBBBBBAa,BBBBBBBB"
        );
        assert_eq!(map.remove_str("AaAaBBBB"), Some(Tag::Int(3)));
        let expected = "AaBBAaAa,AaAaAaAa,AaAaAaBB,AaAaBBAa,AaBBAaBB,AaBBBBAa,AaBBBBBB,BBAaAaAa,BBAaAaBB,BBAaBBAa,BBAaBBBB,BBBBAaAa,BBBBAaBB,BBBBBBAa,BBBBBBBB";
        assert_eq!(order(&map), expected);
        let root = Tag::Compound(map);
        for retained in [root.clone(), clone_tag(&root)] {
            let Tag::Compound(mut retained) = retained else {
                panic!("compound")
            };
            assert_eq!(retained.remove_str("AaAaAaAa"), Some(Tag::Int(0)));
            retained.insert("AaAaAaAa".into(), Tag::Int(0));
            assert_eq!(
                order(&retained),
                "BBAaBBBB,AaBBAaAa,AaAaAaBB,AaAaAaAa,AaAaBBAa,AaBBAaBB,AaBBBBAa,AaBBBBBB,BBAaAaAa,BBAaAaBB,BBAaBBAa,BBBBAaAa,BBBBAaBB,BBBBBBAa,BBBBBBBB"
            );
        }
        let Tag::Compound(mut copy) = copy_tag(&root) else {
            panic!("compound")
        };
        assert_eq!(order(&copy), expected);
        assert_eq!(copy.remove_str("AaAaAaAa"), Some(Tag::Int(0)));
        copy.insert("AaAaAaAa".into(), Tag::Int(0));
        assert_eq!(
            order(&copy),
            "BBAaAaAa,AaBBAaAa,AaAaAaBB,AaAaAaAa,AaAaBBAa,AaBBAaBB,AaBBBBAa,AaBBBBBB,BBAaAaBB,BBAaBBAa,BBAaBBBB,BBBBAaAa,BBBBAaBB,BBBBBBAa,BBBBBBBB"
        );
        let Tag::Compound(mut map) = root else {
            panic!("compound")
        };
        let mut visited = Vec::new();
        map.for_each_mut(|key, value| {
            visited.push(key.to_string().unwrap());
            *value = Tag::Byte(1);
        });
        assert_eq!(visited.join(","), expected);
        assert!(map.values().all(|value| *value == Tag::Byte(1)));
    }

    #[test]
    fn complete_nested_patch_pairs_retain_both_entries_in_java_order() {
        for source in [
            r#"{"minecraft:custom_data":{BB:"first",Aa:"second"},"!minecraft:custom_data":{}}"#,
            r#"{"!minecraft:custom_data":{},"minecraft:custom_data":{BB:"first",Aa:"second"}}"#,
        ] {
            let Tag::Compound(mut map) = parse_snbt(source).unwrap().0 else {
                panic!("compound")
            };
            let order = |map: &Compound| {
                map.keys()
                    .map(|key| key.to_string().unwrap())
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                order(&map),
                ["!minecraft:custom_data", "minecraft:custom_data"]
            );
            let Some(Tag::Compound(nested)) = map.get_str("minecraft:custom_data") else {
                panic!("nested data");
            };
            assert_eq!(order(nested), ["BB", "Aa"]);
            assert_eq!(
                map.get_str("!minecraft:custom_data"),
                Some(&Tag::Compound(Compound::new()))
            );
            for i in 0..31 {
                map.insert(format!("k{i}").as_str().into(), Tag::Int(i));
            }
            let expected = "k30,k11,k10,k13,k12,k15,k14,k17,k16,k19,k18,k0,k1,!minecraft:custom_data,k2,k3,k20,k4,k5,k22,k6,k21,k7,k24,k8,k23,k9,k26,k25,k28,k27,k29,minecraft:custom_data";
            assert_eq!(order(&map).join(","), expected);
            assert_eq!(order(&map.clone()).join(","), expected);
        }
    }

    #[test]
    fn entry_after_removal_and_retain_keep_java_collision_history() {
        let mut map = Compound::from([("BB".into(), Tag::Int(1)), ("Aa".into(), Tag::Int(2))]);
        map.remove_str("BB");
        *map.entry("BB".into()).or_insert_with(|| Tag::Int(3)) = Tag::Int(4);
        *map.entry("Aa".into())
            .or_insert_with(|| panic!("occupied value")) = Tag::Int(5);
        assert_eq!(
            map.iter()
                .map(|(key, value)| (key.to_string().unwrap(), value.clone()))
                .collect::<Vec<_>>(),
            [
                ("Aa".to_owned(), Tag::Int(5)),
                ("BB".to_owned(), Tag::Int(4))
            ],
        );
        let mut visited = Vec::new();
        map.retain(|key, value| {
            visited.push(key.to_string().unwrap());
            *value = Tag::Int(15);
            key.0 != [66, 66]
        });
        assert_eq!(visited, ["Aa", "BB"]);
        assert_eq!(
            map.into_iter().collect::<Vec<_>>(),
            [(JavaString::from("Aa"), Tag::Int(15))],
        );
    }

    #[test]
    fn compound_get_str_family_matches_java_string_and_non_nesting_with_key() {
        let mut empty = Compound::new();
        let mut empty_java = Compound::new();
        assert_eq!(empty.get_str("missing"), empty_java.get(&"missing".into()));
        assert_eq!(
            empty.get_str_mut("missing"),
            empty_java.get_mut(&"missing".into())
        );
        assert_eq!(
            empty.remove_str("missing"),
            empty_java.remove(&"missing".into())
        );

        let inner = Compound::from([("deep".into(), Tag::Int(99))]);
        let mut by_str = Compound::from([
            ("".into(), Tag::Byte(1)),
            ("BB".into(), Tag::Int(10)),
            ("Aa".into(), Tag::Int(20)),
            ("🦀".into(), Tag::Short(7)),
            ("nested".into(), Tag::Compound(inner)),
        ]);
        let mut by_java = by_str.clone();

        for key in [
            "",
            "BB",
            "Aa",
            "🦀",
            "nested",
            "absent",
            "invulnerable_time",
        ] {
            assert_eq!(by_str.get_str(key), by_java.get(&key.into()), "key={key}");
        }
        assert_eq!(
            by_str.get_str("nested").and_then(|tag| match tag {
                Tag::Compound(child) => child.get_str("deep"),
                _ => None,
            }),
            Some(&Tag::Int(99))
        );
        if let Some(Tag::Int(v)) = by_str.get_str_mut("BB") {
            *v = 11;
        }
        if let Some(Tag::Int(v)) = by_java.get_mut(&"BB".into()) {
            *v = 11;
        }
        let order = |m: &Compound| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(order(&by_str), order(&by_java));

        for key in ["absent", "🦀", "BB"] {
            assert_eq!(
                by_str.remove_str(key),
                by_java.remove(&key.into()),
                "remove key={key}"
            );
            assert_eq!(order(&by_str), order(&by_java));
        }

        // Nesting with_key directly must panic on BorrowMutError and recover cleanly after unwind.
        let nested = std::panic::catch_unwind(|| with_key("outer", |_| with_key("inner", |_| ())));
        assert!(nested.is_err());
        assert_eq!(by_str.get_str("Aa"), Some(&Tag::Int(20)));
    }
}
