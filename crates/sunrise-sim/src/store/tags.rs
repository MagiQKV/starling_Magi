use mod_api::EntityTags;
use sunrise_core::{java_hash_set::JavaHashSet, nbt::JavaString};

/// Vanilla `Entity.addTag` refuses a tag once the set holds this many.
pub const MAX_ENTITY_TAGS: usize = 1024;

pub type TagSet = JavaHashSet<JavaString>;

/// The exact pre-frame tag set a journal restores on abort, bucket history included.
#[derive(Clone, Debug, PartialEq)]
pub struct BodyUndoTags(pub TagSet);

enum TagUndoTarget<'j> {
    Slot(&'j mut Option<BodyUndoTags>),
    Sink(&'j mut dyn FnMut(BodyUndoTags)),
}

/// A journal frame's once-only snapshot slot for one body's tag set.
pub struct TagUndoSlot<'j> {
    taken: &'j mut bool,
    target: TagUndoTarget<'j>,
}

impl<'j> TagUndoSlot<'j> {
    pub(crate) fn new(taken: &'j mut bool, sink: &'j mut dyn FnMut(BodyUndoTags)) -> Self {
        Self {
            taken,
            target: TagUndoTarget::Sink(sink),
        }
    }

    pub(crate) fn into_slot(taken: &'j mut bool, slot: &'j mut Option<BodyUndoTags>) -> Self {
        Self {
            taken,
            target: TagUndoTarget::Slot(slot),
        }
    }

    /// Stores a clone of `current` the first time in the frame; later calls do nothing.
    fn save_once(&mut self, current: &TagSet) {
        if !*self.taken {
            *self.taken = true;
            let undo = BodyUndoTags(current.clone());
            match &mut self.target {
                TagUndoTarget::Slot(slot) => **slot = Some(undo),
                TagUndoTarget::Sink(sink) => sink(undo),
            }
        }
    }
}

/// The only live write borrow of a body's tag set; its first write in a frame snapshots the set.
pub struct LiveTagsMut<'a> {
    set: &'a mut TagSet,
    undo: Option<TagUndoSlot<'a>>,
}

impl<'a> LiveTagsMut<'a> {
    pub(crate) fn new(set: &'a mut TagSet, undo: Option<TagUndoSlot<'a>>) -> Self {
        Self { set, undo }
    }

    fn save(&mut self) {
        if let Some(undo) = self.undo.as_mut() {
            undo.save_once(self.set);
        }
    }

    /// Vanilla `addTag`: false at the cap or when already present, with no snapshot taken.
    pub fn add(&mut self, tag: JavaString) -> bool {
        if !TagAuthority::would_add(self.set, &tag) {
            return false;
        }
        self.save();
        TagAuthority::add(self.set, tag)
    }

    /// Vanilla `removeTag`: false when absent, with no snapshot taken.
    pub fn remove(&mut self, tag: &JavaString) -> bool {
        if !self.set.contains(tag) {
            return false;
        }
        self.save();
        TagAuthority::remove(self.set, tag)
    }

    /// `Entity.load` on a live set: `clear()` keeps the bucket count, then insert in NBT order, no cap.
    pub fn reload_in_place(&mut self, nbt_order: impl IntoIterator<Item = JavaString>) {
        self.save();
        TagAuthority::reload(self.set, nbt_order);
    }

    pub fn set(&self) -> &TagSet {
        self.set
    }

    /// The read-only mod view of the live set, in set traversal order.
    pub fn view(&self) -> EntityTags<'_> {
        TagAuthority::view(self.set)
    }
}

/// The pure vanilla tag rules; the mutators are private so only `LiveTagsMut` writes a live set.
pub struct TagAuthority;

impl TagAuthority {
    pub const MAX: usize = MAX_ENTITY_TAGS;

    /// `Entity.load` on a fresh entity: a default set, tags inserted in NBT order, no cap.
    pub fn load_fresh(nbt_order: impl IntoIterator<Item = JavaString>) -> TagSet {
        let mut set = TagSet::default();
        set.extend(nbt_order);
        set
    }

    /// Respawn and conversion: `addTag` per source tag in traversal order, so the cap truncates.
    pub fn copy_by_add(from: &TagSet, to: &mut TagSet) {
        for tag in from.iter() {
            Self::add(to, tag.clone());
        }
    }

    /// `saveWithoutId`: the tags in set traversal order, ready to write as the NBT list.
    pub fn encode_in_order(set: &TagSet) -> Vec<JavaString> {
        set.iter().cloned().collect()
    }

    pub fn view(set: &TagSet) -> EntityTags<'_> {
        EntityTags::from_set(set)
    }

    fn would_add(set: &TagSet, tag: &JavaString) -> bool {
        set.len() < Self::MAX && !set.contains(tag)
    }

    fn add(set: &mut TagSet, tag: JavaString) -> bool {
        Self::would_add(set, &tag) && set.insert(tag)
    }

    fn remove(set: &mut TagSet, tag: &JavaString) -> bool {
        set.remove(tag)
    }

    fn reload(set: &mut TagSet, nbt_order: impl IntoIterator<Item = JavaString>) {
        set.clear();
        set.extend(nbt_order);
    }
}
