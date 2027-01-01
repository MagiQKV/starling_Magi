use super::super::classes_generated::ClassId;
use super::identity::SlotIdentity;
use core::marker::PhantomData;
use std::fmt::Debug;
use sunrise_core::nbt::{JavaString, Tag};
use sunrise_protocol::entity_data::{
    PaintingHolder, PaintingVariant, Particle, ParticleData, Particles, Profile, Value,
};
use sunrise_protocol::item::Stack;

/// `minecraft:particle_type` id of `ParticleTypes.ENTITY_EFFECT` (registration order in 26.3).
pub const ENTITY_EFFECT_PARTICLE_ID: i32 = 28;
/// `minecraft:particle_type` id of `ParticleTypes.SCULK_CHARGE` (registration order in 26.3).
pub const SCULK_CHARGE_PARTICLE_ID: i32 = 48;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncedHeader {
    pub dirty: u64,
}

const _: () = assert!(core::mem::size_of::<SyncedHeader>() == 8);

impl SyncedHeader {
    pub const BITS: u8 = 64;

    /// Header bit of slot `index`; slots 0..8 live in the base byte, so `index >= 8`.
    pub const fn bit_of(index: u8) -> u8 {
        index - 8
    }

    pub const fn is_dirty(&self, bit: u8) -> bool {
        ((self.dirty >> bit) & 1) != 0
    }

    pub const fn any_dirty(&self) -> bool {
        self.dirty != 0
    }

    pub fn mark_dirty(&mut self, bit: u8) {
        self.dirty |= 1u64 << bit;
    }

    pub fn clear_dirty(&mut self, bit: u8) {
        self.dirty &= !(1u64 << bit);
    }

    pub fn set_dirty_bit(&mut self, bit: u8, dirty: bool) {
        if dirty {
            self.mark_dirty(bit);
        } else {
            self.clear_dirty(bit);
        }
    }
}

pub trait Class: 'static {
    const ID: ClassId;
}

/// `Self` is `C` or one of its Java superclasses.
pub trait Ancestor<C: Class>: Class {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Changed {
    Unchanged,
    Changed,
}

impl Changed {
    pub const fn is_changed(self) -> bool {
        matches!(self, Self::Changed)
    }
}

macro_rules! accessor {
    ($name:ident) => {
        pub struct $name<T, C> {
            index: u8,
            serializer: i32,
            _marker: PhantomData<fn() -> (T, C)>,
        }

        impl<T, C> $name<T, C> {
            pub const fn new(index: u8, serializer: i32) -> Self {
                Self {
                    index,
                    serializer,
                    _marker: PhantomData,
                }
            }

            pub const fn index(&self) -> u8 {
                self.index
            }

            pub const fn serializer(&self) -> i32 {
                self.serializer
            }
        }

        impl<T, C> Clone for $name<T, C> {
            fn clone(&self) -> Self {
                *self
            }
        }

        impl<T, C> Copy for $name<T, C> {}

        impl<T, C> Debug for $name<T, C> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($name))
                    .field("index", &self.index)
                    .field("serializer", &self.serializer)
                    .finish()
            }
        }
    };
}

accessor!(Accessor);
accessor!(ForcedAccessor);
accessor!(IdentityAccessor);

/// Java `Float.equals`: equal float-to-int bits, so `NaN == NaN` and `0.0 != -0.0`.
pub fn java_f32_eq(a: f32, b: f32) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

/// A value one synced slot holds; equality is the slot type's Java `equals`.
pub trait SlotValue: Clone + Debug + Send + 'static {
    fn java_eq(a: &Self, b: &Self) -> bool;
    fn to_wire(&self) -> Value;
    fn into_wire(self) -> Value {
        self.to_wire()
    }
    fn from_wire(value: Value) -> Option<Self>;
}

/// The slot value of an identity slot with its Java reference identity (`initial` is set once at construction).
#[derive(Clone, Debug)]
pub struct Identified<T> {
    pub(super) value: T,
    pub(super) identity: SlotIdentity,
    pub(super) initial: SlotIdentity,
}

macro_rules! copy_slot_value {
    ($ty:ty, $variant:ident) => {
        impl SlotValue for $ty {
            fn java_eq(a: &Self, b: &Self) -> bool {
                a == b
            }

            fn to_wire(&self) -> Value {
                Value::$variant(*self)
            }

            fn from_wire(value: Value) -> Option<Self> {
                match value {
                    Value::$variant(x) => Some(x),
                    _ => None,
                }
            }
        }
    };
}

copy_slot_value!(i8, Byte);
copy_slot_value!(i32, Int);
copy_slot_value!(i64, Long);
copy_slot_value!(bool, Bool);
copy_slot_value!([i32; 3], Pos);
copy_slot_value!(Option<[i32; 3]>, OptPos);
copy_slot_value!(Option<u128>, OptUuid);

impl SlotValue for String {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a == b
    }

    fn to_wire(&self) -> Value {
        Value::String(self.clone())
    }

    fn into_wire(self) -> Value {
        Value::String(self)
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::String(x) => Some(x),
            _ => None,
        }
    }
}

impl SlotValue for f32 {
    fn java_eq(a: &Self, b: &Self) -> bool {
        java_f32_eq(*a, *b)
    }

    fn to_wire(&self) -> Value {
        Value::Float(*self)
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::Float(x) => Some(x),
            _ => None,
        }
    }
}

impl SlotValue for [f32; 3] {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a.iter().zip(b.iter()).all(|(x, y)| java_f32_eq(*x, *y))
    }

    fn to_wire(&self) -> Value {
        Value::Floats(self.to_vec())
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::Floats(v) => <[f32; 3]>::try_from(v).ok(),
            _ => None,
        }
    }
}

impl SlotValue for [f32; 4] {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a.iter().zip(b.iter()).all(|(x, y)| java_f32_eq(*x, *y))
    }

    fn to_wire(&self) -> Value {
        Value::Floats(self.to_vec())
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::Floats(v) => <[f32; 4]>::try_from(v).ok(),
            _ => None,
        }
    }
}

/// `OPTIONAL_UNSIGNED_INT`: 0 is absent, otherwise the value plus one.
impl SlotValue for Option<u32> {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a == b
    }

    fn to_wire(&self) -> Value {
        Value::Id(self.map_or(0, |x| (x as i32).wrapping_add(1)))
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::Id(0) => Some(None),
            Value::Id(n) if n > 0 => Some(Some((n - 1) as u32)),
            _ => None,
        }
    }
}

macro_rules! id_slot {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        pub struct $name(pub i32);

        impl SlotValue for $name {
            fn java_eq(a: &Self, b: &Self) -> bool {
                a == b
            }

            fn to_wire(&self) -> Value {
                Value::Id(self.0)
            }

            fn from_wire(value: Value) -> Option<Self> {
                match value {
                    Value::Id(x) => Some(Self(x)),
                    _ => None,
                }
            }
        }
    };
}

id_slot!(SlotArmadilloState);
id_slot!(SlotBlockState);
id_slot!(SlotCopperGolemState);
id_slot!(SlotDirection);
id_slot!(SlotDyeColor);
id_slot!(SlotHumanoidArm);
id_slot!(SlotPose);
id_slot!(SlotSnifferState);
id_slot!(SlotVariantId);
id_slot!(SlotWeatherState);

/// `OPTIONAL_BLOCK_STATE`: 0 is absent.
impl SlotValue for Option<SlotBlockState> {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a == b
    }

    fn to_wire(&self) -> Value {
        Value::Id(self.map_or(0, |s| s.0))
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::Id(0) => Some(None),
            Value::Id(n) => Some(Some(SlotBlockState(n))),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SlotComponent(pub Tag);

impl Default for SlotComponent {
    fn default() -> Self {
        Self(Tag::String(JavaString::default()))
    }
}

impl SlotValue for SlotComponent {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a == b
    }

    fn to_wire(&self) -> Value {
        Value::Text(self.0.clone())
    }

    fn into_wire(self) -> Value {
        Value::Text(self.0)
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::Text(tag) => Some(Self(tag)),
            _ => None,
        }
    }
}

impl SlotValue for Option<SlotComponent> {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a == b
    }

    fn to_wire(&self) -> Value {
        Value::OptText(self.as_ref().map(|c| c.0.clone()))
    }

    fn into_wire(self) -> Value {
        Value::OptText(self.map(|c| c.0))
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::OptText(tag) => Some(tag.map(SlotComponent)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SlotVillagerData {
    pub kind: i32,
    pub profession: i32,
    pub level: i32,
}

impl SlotValue for SlotVillagerData {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a == b
    }

    fn to_wire(&self) -> Value {
        Value::Ids(vec![self.kind, self.profession, self.level])
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::Ids(ids) => match ids[..] {
                [kind, profession, level] => Some(Self {
                    kind,
                    profession,
                    level,
                }),
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SlotPaintingVariant(pub PaintingHolder);

impl Default for SlotPaintingVariant {
    fn default() -> Self {
        Self(PaintingHolder::Direct(PaintingVariant {
            width: 1,
            height: 1,
            asset_id: "minecraft:kebab".to_owned(),
            title: None,
            author: None,
        }))
    }
}

impl SlotValue for SlotPaintingVariant {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a == b
    }

    fn to_wire(&self) -> Value {
        Value::PaintingVariant(self.0.clone())
    }

    fn into_wire(self) -> Value {
        Value::PaintingVariant(self.0)
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::PaintingVariant(holder) => Some(Self(holder)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlotResolvableProfile(pub Profile);

impl SlotValue for SlotResolvableProfile {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a == b
    }

    fn to_wire(&self) -> Value {
        Value::Profile(self.0.clone())
    }

    fn into_wire(self) -> Value {
        Value::Profile(self.0)
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::Profile(profile) => Some(Self(profile)),
            _ => None,
        }
    }
}

/// An item stack slot value; a count of 0 or less is the empty stack.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlotItemStack {
    stack: Option<Stack>,
}

impl SlotItemStack {
    pub const fn empty() -> Self {
        Self { stack: None }
    }

    pub fn new(item: i32, count: i32) -> Self {
        Self {
            stack: Some(Stack::new(item, count)),
        }
    }

    pub fn from_stack(stack: Option<Stack>) -> Self {
        Self { stack }
    }

    pub fn stack(&self) -> Option<&Stack> {
        self.stack.as_ref().filter(|s| s.count > 0)
    }

    pub fn is_empty(&self) -> bool {
        self.count() <= 0
    }

    pub fn count(&self) -> i32 {
        self.stack.as_ref().map_or(0, |s| s.count)
    }

    pub fn shrink(&mut self, n: i32) {
        if let Some(stack) = &mut self.stack {
            stack.count = stack.count.saturating_sub(n);
        }
    }

    pub fn grow(&mut self, n: i32) {
        self.shrink(n.saturating_neg());
    }
}

impl SlotValue for SlotItemStack {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a == b
    }

    fn to_wire(&self) -> Value {
        Value::Item(self.stack().cloned())
    }

    fn into_wire(self) -> Value {
        Value::Item(self.stack.filter(|s| s.count > 0))
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::Item(stack) => Some(Self {
                stack: stack.filter(|s| s.count > 0),
            }),
            _ => None,
        }
    }
}

/// One `ParticleOptions` value; the default is `AreaEffectCloud.DEFAULT_PARTICLE`.
#[derive(Clone, Debug, PartialEq)]
pub struct SlotParticle(pub Particle);

impl Default for SlotParticle {
    fn default() -> Self {
        Self(Particle {
            id: ENTITY_EFFECT_PARTICLE_ID,
            data: Some(ParticleData::Color(-1)),
        })
    }
}

impl SlotValue for SlotParticle {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a == b
    }

    fn to_wire(&self) -> Value {
        Value::Particle(self.0.clone())
    }

    fn into_wire(self) -> Value {
        Value::Particle(self.0)
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::Particle(particle) => Some(Self(particle)),
            _ => None,
        }
    }
}

/// A `List<ParticleOptions>`; each element keeps its own Java identity.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlotParticles(pub Vec<Identified<SlotParticle>>);

impl SlotParticles {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl SlotValue for SlotParticles {
    fn java_eq(a: &Self, b: &Self) -> bool {
        a == b
    }

    fn to_wire(&self) -> Value {
        let list: Vec<Particle> = self.0.iter().map(|e| e.value().0.clone()).collect();
        Value::Particles(Particles::from(list))
    }

    fn into_wire(self) -> Value {
        let list: Vec<Particle> = self.0.into_iter().map(|e| e.into_value().0).collect();
        Value::Particles(Particles::from(list))
    }

    fn from_wire(value: Value) -> Option<Self> {
        match value {
            Value::Particles(list) => Some(Self(
                list.to_vec()
                    .into_iter()
                    .map(|p| Identified::fresh(SlotParticle(p)))
                    .collect(),
            )),
            _ => None,
        }
    }
}
