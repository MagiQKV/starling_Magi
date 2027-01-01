//! Byte buffers with vanilla's primitive encodings (FriendlyByteBuf, VarInt,
//! VarLong, ByteBufCodecs) and the `Codec` building blocks packets are
//! composed from, mirroring `StreamCodec.composite`.
//!
//! For the outgoing writer and VarInt helpers, import `Writer`, `write_varint`
//! and `varint_size` from [`sunrise_core::vanilla_bytes`].
use crate::{Error, Result};
use std::marker::PhantomData;
use sunrise_core::{identifier, nbt, nbt::Tag, vanilla_bytes::Writer};

/// Vanilla's default NBT quota for network tags (NbtAccounter.defaultQuota).
pub const NBT_QUOTA: usize = nbt::Limits::network().max_bytes;
/// The most tags one network NBT value can hold within [`NBT_QUOTA`], using
/// vanilla's minimum eight-byte per-tag heap charge.
pub const NBT_MAX_TAGS: usize = nbt::Limits::network().max_nodes;

/// Whether a peer can read `tag` as network NBT: written within [`NBT_QUOTA`], then read back by
/// [`Reader::nbt`] under the receiver's own limits (`NbtAccounter.defaultQuota` and its tag count).
pub fn check_network_nbt(tag: &Tag) -> Result<()> {
    let limits = nbt::Limits {
        max_bytes: NBT_QUOTA,
        ..nbt::Limits::default()
    };
    let bytes = nbt::write_network(tag, limits).map_err(|e| Error::new(format!("NBT: {e}")))?;
    Reader::new(&bytes).nbt().map(drop)
}

/// A cursor over a received packet body.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    names: Option<&'a dyn crate::item::Names>,
    payload_codecs: Option<&'a crate::packets::custom_payload::PayloadCodecs>,
}
impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            names: None,
            payload_codecs: None,
        }
    }
    /// Read using this connection's frozen custom-payload codecs.
    pub fn with_payload_codecs(
        data: &'a [u8],
        codecs: &'a crate::packets::custom_payload::PayloadCodecs,
    ) -> Self {
        Self {
            data,
            pos: 0,
            names: None,
            payload_codecs: Some(codecs),
        }
    }
    /// Use the peer's synchronized registry IDs when decoding stream values.
    pub fn with_names(mut self, names: &'a dyn crate::item::Names) -> Self {
        self.names = Some(names);
        self
    }
    pub(crate) fn consume_effect_kind(
        &self,
        id: i32,
    ) -> Option<crate::item::consume_effects::Kind> {
        match self.names {
            Some(names) => names.consume_effect_kind(id),
            None => crate::item::consume_effects::builtin_name(id)
                .map(|_| crate::item::consume_effects::Kind::Builtin(id)),
        }
    }
    pub(crate) fn consume_effect_admissions(
        &self,
    ) -> Option<&'a crate::item::consume_effects::AdmissionLookup<'a>> {
        self.names?.consume_effect_admissions()
    }
    pub(crate) fn registry_entry(
        &self,
        registry: &str,
        id: i32,
    ) -> Option<(&'a str, Option<&'a Tag>)> {
        self.names?.registry_entry(registry, id)
    }
    pub(crate) fn contains_registry_entry(&self, registry: &str, name: &str) -> bool {
        self.names
            .is_some_and(|names| names.contains_entry(registry, name))
    }
    pub(crate) fn block_state_count(&self) -> Option<usize> {
        self.names?.block_state_count()
    }

    pub fn subreader(&mut self, size: usize) -> Result<Self> {
        Ok(Self {
            data: self.bytes(size)?,
            pos: 0,
            names: self.names,
            payload_codecs: self.payload_codecs,
        })
    }
    pub(crate) fn payload_codecs(&self) -> Option<&crate::packets::custom_payload::PayloadCodecs> {
        self.payload_codecs
    }
    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
    pub fn position(&self) -> usize {
        self.pos
    }
    /// The bytes read since `start` (a `position()`).
    pub fn since(&self, start: usize) -> &'a [u8] {
        &self.data[start.min(self.pos)..self.pos]
    }
    pub(crate) fn unread(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }
    pub fn rest(&mut self) -> &'a [u8] {
        let rest = &self.data[self.pos..];
        self.pos = self.data.len();
        rest
    }
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.remaining() < n {
            return Err(Error::new(format!(
                "needed {n} bytes, {} left",
                self.remaining()
            )));
        }
        let out = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.bytes(N)?.try_into().expect("length checked"))
    }
    /// Read one byte for the variable-width primitive codecs.
    ///
    /// `u8` goes through the fixed-width array path, which is useful for the
    /// public primitive API but needlessly builds a one-byte slice for every
    /// group in a VarInt. Keeping this tiny cursor operation separate lets
    /// the hot codecs do one bounds check and one cursor increment per byte.
    #[inline]
    fn next_byte(&mut self) -> Result<u8> {
        let Some(&byte) = self.data.get(self.pos) else {
            return Err(Error::new(format!(
                "needed 1 bytes, {} left",
                self.remaining()
            )));
        };
        self.pos += 1;
        Ok(byte)
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    pub fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }
    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }
    pub fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.array()?))
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.array()?))
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.array()?))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.array()?))
    }
    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.array()?))
    }
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_be_bytes(self.array()?))
    }
    pub fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_be_bytes(self.array()?))
    }
    /// VarInt.read: at most five 7-bit groups, least significant first.
    pub fn varint(&mut self) -> Result<i32> {
        // Packet ids and counts are overwhelmingly one byte. Handle that
        // shape directly, then use the same cursor operation for the less
        // common continuation groups.
        let first = self.next_byte()?;
        if first & 0x80 == 0 {
            return Ok(i32::from(first));
        }
        let mut value = u32::from(first & 0x7F);
        for i in 1..5 {
            let b = self.next_byte()?;
            value |= u32::from(b & 0x7F) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(value as i32);
            }
        }
        Err(Error::new("VarInt too big"))
    }
    /// VarLong.read: at most ten 7-bit groups.
    pub fn varlong(&mut self) -> Result<i64> {
        let first = self.next_byte()?;
        if first & 0x80 == 0 {
            return Ok(i64::from(first));
        }
        let mut value = u64::from(first & 0x7F);
        for i in 1..10 {
            let b = self.next_byte()?;
            value |= u64::from(b & 0x7F) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(value as i64);
            }
        }
        Err(Error::new("VarLong too big"))
    }
    /// A VarInt count that must fit in what is left (ByteBufCodecs.readCount).
    pub fn count(&mut self, max: usize) -> Result<usize> {
        let n = self.varint()?;
        let n = usize::try_from(n).map_err(|_| Error::new(format!("negative count {n}")))?;
        if n > max {
            return Err(Error::new(format!(
                "{n} elements is more than allowed {max}"
            )));
        }
        Ok(n)
    }
    /// Utf8String.read: VarInt byte length, UTF-8, at most `max` chars of Java's
    /// String (UTF-16 units: a character outside the BMP counts twice).
    pub fn string(&mut self, max: usize) -> Result<String> {
        self.string_field(max).map(|(text, _)| text)
    }
    pub(crate) fn string_field(&mut self, max: usize) -> Result<(String, usize)> {
        let len = self.count(max.saturating_mul(3))?;
        let s = java_utf8(self.bytes(len)?);
        if s.encode_utf16().count() > max {
            return Err(Error::new(format!("string longer than {max} chars")));
        }
        Ok((s, len))
    }
    pub fn byte_array(&mut self, max: usize) -> Result<Vec<u8>> {
        let len = self.count(max)?;
        Ok(self.bytes(len)?.to_vec())
    }
    pub fn uuid(&mut self) -> Result<u128> {
        Ok(u128::from_be_bytes(self.array()?))
    }
    /// A network NBT tag (NbtIo.readAnyTag without a root name); `End` means none.
    pub fn nbt(&mut self) -> Result<Tag> {
        self.nbt_within(nbt::Limits::network())
    }
    /// [`Self::nbt`] within `limits`, for a codec whose writer uses the same ones.
    pub fn nbt_within(&mut self, limits: nbt::Limits) -> Result<Tag> {
        let (tag, used) = nbt::read_network(&self.data[self.pos..], limits)
            .map_err(|e| Error::new(format!("NBT: {e}")))?;
        self.pos += used;
        Ok(tag)
    }
    /// The same NBT decoder, writing a tape of its values into a copy of the body.
    pub(crate) fn stage_nbt(&mut self, limits: nbt::Limits, copy: &mut [u8]) -> Result<u8> {
        let (id, used) = nbt::pack_network(&self.data[self.pos..], &mut copy[self.pos..], limits)
            .map_err(|e| Error::new(format!("NBT: {e}")))?;
        self.pos += used;
        Ok(id)
    }
    pub fn long_array(&mut self) -> Result<Vec<i64>> {
        let n = self.count(self.remaining() / 8)?;
        (0..n).map(|_| self.i64()).collect()
    }
    pub fn fixed_longs(&mut self, n: usize) -> Result<Vec<i64>> {
        if self.remaining() < n * 8 {
            return Err(Error::new("fixed long array past the end"));
        }
        (0..n).map(|_| self.i64()).collect()
    }
}

/// Java's UTF-8 replacement decoder, as used by Utf8String.read and by a reader
/// opened on a UTF-8 file (Guava's `Files.newReader`). Most malformed
/// sequences have Rust's maximal-subpart grouping, but Java consumes an encoded
/// surrogate (including its truncated two-byte prefix) as one replacement.
pub fn java_utf8(mut bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len());
    loop {
        match std::str::from_utf8(bytes) {
            Ok(valid) => {
                output.push_str(valid);
                return output;
            }
            Err(error) => {
                let (valid, rest) = bytes.split_at(error.valid_up_to());
                output.push_str(std::str::from_utf8(valid).expect("validated UTF-8 prefix"));
                bytes = rest;
                let surrogate = bytes[0] == 0xed
                    && bytes
                        .get(1)
                        .is_some_and(|byte| (0xa0..=0xbf).contains(byte));
                let consumed = if surrogate {
                    if bytes.get(2).is_some_and(|byte| byte & 0xc0 == 0x80) {
                        3
                    } else {
                        2
                    }
                } else {
                    error.error_len().unwrap_or(bytes.len())
                };
                output.push('\u{fffd}');
                bytes = &bytes[consumed..];
            }
        }
    }
}

/// A wire encoding for values of type `T` (vanilla's StreamCodec).
pub trait Codec<T> {
    fn read(r: &mut Reader) -> Result<T>;
    fn write(v: &T, w: &mut Writer);
    /// Validate a value before allocating its encoded body.
    #[inline]
    fn validate(_v: &T) -> Result<()> {
        Ok(())
    }
    /// Validate using this connection's frozen custom-payload codecs.
    #[inline]
    fn validate_with_payload_codecs(
        v: &T,
        _codecs: &crate::packets::custom_payload::PayloadCodecs,
    ) -> Result<()> {
        Self::validate(v)
    }
}
macro_rules! primitive {
    ($name:ident, $ty:ty, $read:ident, $write:ident) => {
        pub struct $name;
        impl Codec<$ty> for $name {
            #[inline]
            fn read(r: &mut Reader) -> Result<$ty> {
                r.$read()
            }
            #[inline]
            fn write(v: &$ty, w: &mut Writer) {
                w.$write(*v)
            }
        }
    };
}
primitive!(Bool, bool, bool, bool);
primitive!(Byte, i8, i8, i8);
primitive!(UByte, u8, u8, u8);
primitive!(Short, i16, i16, i16);
primitive!(UShort, u16, u16, u16);
primitive!(Int, i32, i32, i32);
primitive!(Long, i64, i64, i64);
primitive!(Float, f32, f32, f32);
primitive!(Double, f64, f64, f64);
primitive!(VarInt, i32, varint, varint);
primitive!(VarLong, i64, varlong, varlong);
primitive!(Uuid, u128, uuid, uuid);

/// ByteBufCodecs.STRING_UTF8 (32767 chars).
pub struct Str;
impl Codec<String> for Str {
    fn read(r: &mut Reader) -> Result<String> {
        StrN::<32767>::read(r)
    }
    fn write(v: &String, w: &mut Writer) {
        StrN::<32767>::write(v, w);
    }
    fn validate(v: &String) -> Result<()> {
        StrN::<32767>::validate(v)
    }
}
/// A string with a smaller vanilla limit, e.g. player names (16).
pub struct StrN<const N: usize>;
impl<const N: usize> Codec<String> for StrN<N> {
    fn read(r: &mut Reader) -> Result<String> {
        r.string(N)
    }
    fn write(v: &String, w: &mut Writer) {
        w.string(v);
    }
    fn validate(v: &String) -> Result<()> {
        // Utf8String.write checks Java's UTF-16 length. A valid Rust string
        // cannot take more than three UTF-8 bytes per UTF-16 code unit.
        if v.len() > N && v.encode_utf16().nth(N).is_some() {
            return Err(Error::new(format!("string exceeds {N} UTF-16 code units")));
        }
        Ok(())
    }
}
/// Identifier.STREAM_CODEC: a validated resource location, with the default namespace.
pub struct Ident;
impl Ident {
    const MAX: usize = 32767;
    /// The wire text, not yet validated as an identifier.
    fn read_text<'a>(r: &mut Reader<'a>) -> Result<&'a str> {
        let len = r.count(Self::MAX * 3)?;
        let value = r.bytes(len)?;
        std::str::from_utf8(value).map_err(|_| Error::new("invalid resource identifier"))
    }
    /// All valid identifiers are ASCII, so byte and UTF-16 unit counts agree.
    fn check_length(value: &str) -> Result<()> {
        if value.len() > Self::MAX {
            return Err(Error::new(format!(
                "string longer than {} chars",
                Self::MAX
            )));
        }
        Ok(())
    }
    /// Borrow the validated spelling on the wire. An empty namespace still denotes `minecraft`.
    pub(crate) fn read_borrowed<'a>(r: &mut Reader<'a>) -> Result<&'a str> {
        let value = Self::read_text(r)?;
        identifier::validate(value).map_err(|_| Error::new("invalid resource identifier"))?;
        Self::check_length(value)?;
        Ok(value)
    }
    /// Identifier.STREAM_CODEC straight into a typed [`identifier::Identifier`]: the text is
    /// validated once, by the parse that builds it, with the same default namespace.
    pub fn read_identifier(r: &mut Reader) -> Result<identifier::Identifier> {
        let value = Self::read_text(r)?;
        Self::check_length(value)?;
        identifier::Identifier::parse(value).map_err(|_| Error::new("invalid resource identifier"))
    }
}
impl Codec<String> for Ident {
    fn read(r: &mut Reader) -> Result<String> {
        let value = Self::read_borrowed(r)?;
        match value.split_once(':') {
            Some(("", path)) => Ok(format!("minecraft:{path}")),
            Some(_) => Ok(value.to_owned()),
            None => Ok(format!("minecraft:{value}")),
        }
    }
    fn write(v: &String, w: &mut Writer) {
        w.string(v)
    }
}
/// VarInt-prefixed bytes.
pub struct Bytes;
impl Codec<Vec<u8>> for Bytes {
    fn read(r: &mut Reader) -> Result<Vec<u8>> {
        r.byte_array(r.remaining())
    }
    fn write(v: &Vec<u8>, w: &mut Writer) {
        w.byte_array(v)
    }
}
/// ByteBufCodecs.byteArray(N): VarInt-prefixed bytes, at most N.
pub struct BytesN<const N: usize>;
impl<const N: usize> Codec<Vec<u8>> for BytesN<N> {
    fn read(r: &mut Reader) -> Result<Vec<u8>> {
        r.byte_array(N)
    }
    fn write(v: &Vec<u8>, w: &mut Writer) {
        w.byte_array(v)
    }
}
/// Everything left in the packet (custom payloads).
pub struct Rest;
impl Codec<Vec<u8>> for Rest {
    fn read(r: &mut Reader) -> Result<Vec<u8>> {
        Ok(r.rest().to_vec())
    }
    fn write(v: &Vec<u8>, w: &mut Writer) {
        w.bytes(v)
    }
}
/// Everything left in the packet, at most N bytes: vanilla's unknown login query payloads
/// (`readableBytes()` outside `0..=N` throws "Payload may not be larger than N bytes").
pub struct RestN<const N: usize>;
impl<const N: usize> Codec<Vec<u8>> for RestN<N> {
    fn read(r: &mut Reader) -> Result<Vec<u8>> {
        if r.remaining() > N {
            return Err(Error::new(format!(
                "Payload may not be larger than {N} bytes"
            )));
        }
        Ok(r.rest().to_vec())
    }
    fn write(v: &Vec<u8>, w: &mut Writer) {
        w.bytes(v)
    }
}
/// Any network NBT tag (`Tag::End` when absent).
pub struct Nbt;
impl Codec<Tag> for Nbt {
    fn read(r: &mut Reader) -> Result<Tag> {
        r.nbt()
    }
    fn write(v: &Tag, w: &mut Writer) {
        w.nbt(v)
    }
}
/// `ByteBufCodecs.OPTIONAL_COMPOUND_TAG`: `Tag::End` when absent;
/// `FriendlyByteBuf.readNbt` reads using `NbtAccounter.defaultQuota` (2 MiB of heap).
pub struct OptionalCompoundTag;
impl Codec<Tag> for OptionalCompoundTag {
    fn read(r: &mut Reader) -> Result<Tag> {
        let (tag, used) = Tag::from_network_bytes(r.unread(), None)
            .map_err(|error| Error::new(format!("NBT: {error}")))?;
        match tag {
            Tag::End | Tag::Compound(_) => {
                r.pos += used;
                Ok(tag)
            }
            _ => Err(Error::new("NBT: expected compound tag or end")),
        }
    }
    fn validate(v: &Tag) -> Result<()> {
        match v {
            Tag::End => Ok(()),
            Tag::Compound(_) => {
                // Readable under the peer's heap quota, not just small on wire: summed in one
                // walk of the tree, without encoding it or decoding a second copy.
                nbt::network_heap_within(v, nbt::NETWORK_NBT_QUOTA)
                    .map_err(|error| Error::new(format!("NBT: {error}")))
            }
            _ => Err(Error::new("NBT: expected compound tag or end")),
        }
    }
    fn write(v: &Tag, w: &mut Writer) {
        if matches!(v, Tag::End) {
            w.u8(0);
            return;
        }
        assert!(
            matches!(v, Tag::Compound(_)),
            "OptionalCompoundTag::write requires Tag::Compound or Tag::End"
        );
        w.try_nbt(v, nbt::Limits::unlimited_heap())
            .expect("OptionalCompoundTag must be validated before write");
    }
}
/// Network NBT with `NbtAccounter.unlimitedHeap()` limits.
pub struct TrustedNbt;
impl Codec<Tag> for TrustedNbt {
    fn read(r: &mut Reader) -> Result<Tag> {
        r.nbt_within(nbt::Limits::unlimited_heap())
    }
    fn write(v: &Tag, w: &mut Writer) {
        w.nbt_within(v, nbt::Limits::unlimited_heap())
    }
}
/// `ByteBufCodecs.TRUSTED_COMPOUND_TAG`: unlimited-heap NBT with a required compound root.
pub struct TrustedCompound;
impl Codec<Tag> for TrustedCompound {
    fn read(r: &mut Reader) -> Result<Tag> {
        let tag = TrustedNbt::read(r)?;
        if !matches!(tag, Tag::Compound(_)) {
            nbt::discard_tag(tag);
            return Err(Error::new("Expected non-null compound tag"));
        }
        Ok(tag)
    }
    fn validate(v: &Tag) -> Result<()> {
        match v {
            Tag::Compound(_) => nbt::write_network(v, nbt::Limits::unlimited_heap())
                .map(|_| ())
                .map_err(|e| Error::new(format!("NBT: {e}"))),
            Tag::End => Err(Error::new("Expected non-null compound tag")),
            _ => Err(Error::new("NBT: expected compound tag")),
        }
    }
    fn write(v: &Tag, w: &mut Writer) {
        TrustedNbt::write(v, w)
    }
}
/// Whether `id` is a registered mod data component type: the client and server both register
/// them (`Hooks::component_types`), so text carrying an item with one (a `show_item` hover)
/// decodes as vanilla's `DataComponentPatch.CODEC` does through the full component registry.
fn native_component(id: &str) -> bool {
    crate::item::custom::id(id).is_some()
}

/// `ComponentSerialization.TRUSTED_STREAM_CODEC` and `TRUSTED_CONTEXT_FREE_STREAM_CODEC`:
/// read unlimited-heap NBT, then decode it as a component.
pub struct TrustedComponent;
impl TrustedComponent {
    /// Check a component already read as part of a synchronized registry entry.
    pub(crate) fn validate_tag(tag: &Tag, r: &Reader) -> Result<()> {
        if *tag == Tag::End {
            return Err(Error::new("Expected non-null compound tag"));
        }
        sunrise_world::component_value::source::text_from_tag(tag, &native_component, &|item| {
            r.contains_registry_entry("minecraft:item", item)
        })
        .map_err(|e| Error::new(format!("Failed to decode: {e}")))?;
        Ok(())
    }
}
impl Codec<Tag> for TrustedComponent {
    fn read(r: &mut Reader) -> Result<Tag> {
        let tag = TrustedNbt::read(r)?;
        Self::validate_tag(&tag, r)?;
        Ok(tag)
    }
    fn write(v: &Tag, w: &mut Writer) {
        TrustedNbt::write(v, w)
    }
}
/// `Style.Serializer.TRUSTED_STREAM_CODEC`: unlimited-heap NBT decoded as a style map.
pub struct TrustedStyle;
impl Codec<Tag> for TrustedStyle {
    fn read(r: &mut Reader) -> Result<Tag> {
        let tag = TrustedNbt::read(r)?;
        if let Err(error) = sunrise_world::component_value::source::validate_text_style(
            &tag,
            &native_component,
            &|item| r.contains_registry_entry("minecraft:item", item),
        ) {
            nbt::discard_tag(tag);
            return Err(Error::new(format!("Failed to decode: {error}")));
        }
        Ok(tag)
    }
    fn write(v: &Tag, w: &mut Writer) {
        TrustedNbt::write(v, w)
    }
}
/// ByteBufCodecs.LONG_ARRAY.
pub struct Longs;
impl Codec<Vec<i64>> for Longs {
    fn read(r: &mut Reader) -> Result<Vec<i64>> {
        r.long_array()
    }
    fn write(v: &Vec<i64>, w: &mut Writer) {
        w.long_array(v)
    }
}
/// ByteBufCodecs.list(): VarInt count then elements.
pub struct List<C>(PhantomData<C>);
impl<T, C: Codec<T>> Codec<Vec<T>> for List<C> {
    fn read(r: &mut Reader) -> Result<Vec<T>> {
        let n = r.count(r.remaining())?;
        (0..n).map(|_| C::read(r)).collect()
    }
    fn validate(v: &Vec<T>) -> Result<()> {
        for e in v {
            C::validate(e)?;
        }
        Ok(())
    }
    fn validate_with_payload_codecs(
        v: &Vec<T>,
        codecs: &crate::packets::custom_payload::PayloadCodecs,
    ) -> Result<()> {
        for e in v {
            C::validate_with_payload_codecs(e, codecs)?;
        }
        Ok(())
    }
    fn write(v: &Vec<T>, w: &mut Writer) {
        w.varint(v.len() as i32);
        for e in v {
            C::write(e, w);
        }
    }
}
/// ByteBufCodecs.optional(): a boolean presence flag.
pub struct Opt<C>(PhantomData<C>);
impl<T, C: Codec<T>> Codec<Option<T>> for Opt<C> {
    fn read(r: &mut Reader) -> Result<Option<T>> {
        if r.bool()? {
            Ok(Some(C::read(r)?))
        } else {
            Ok(None)
        }
    }
    fn validate(v: &Option<T>) -> Result<()> {
        if let Some(v) = v {
            C::validate(v)?;
        }
        Ok(())
    }
    fn validate_with_payload_codecs(
        v: &Option<T>,
        codecs: &crate::packets::custom_payload::PayloadCodecs,
    ) -> Result<()> {
        if let Some(v) = v {
            C::validate_with_payload_codecs(v, codecs)?;
        }
        Ok(())
    }
    fn write(v: &Option<T>, w: &mut Writer) {
        w.bool(v.is_some());
        if let Some(v) = v {
            C::write(v, w);
        }
    }
}
/// ByteBufCodecs.OPTIONAL_VAR_INT: 0 = empty, otherwise value + 1.
pub struct OptVarInt;
impl Codec<Option<i32>> for OptVarInt {
    fn read(r: &mut Reader) -> Result<Option<i32>> {
        let v = r.varint()?;
        Ok(if v == 0 { None } else { Some(v - 1) })
    }
    fn write(v: &Option<i32>, w: &mut Writer) {
        w.varint(v.map_or(0, |v| v + 1))
    }
}
/// Vec3i.STREAM_CODEC: three var ints.
pub struct VarVec3i;
impl Codec<[i32; 3]> for VarVec3i {
    fn read(r: &mut Reader) -> Result<[i32; 3]> {
        Ok([r.varint()?, r.varint()?, r.varint()?])
    }
    fn write(v: &[i32; 3], w: &mut Writer) {
        for n in v {
            w.varint(*n);
        }
    }
}
/// Vec3.STREAM_CODEC: three doubles.
pub struct Vec3d;
impl Codec<[f64; 3]> for Vec3d {
    fn read(r: &mut Reader) -> Result<[f64; 3]> {
        Ok([r.f64()?, r.f64()?, r.f64()?])
    }
    fn write(v: &[f64; 3], w: &mut Writer) {
        for c in v {
            w.f64(*c);
        }
    }
}
/// BlockPos.STREAM_CODEC: x (26 bits), z (26 bits), y (12 bits) in one long.
pub struct Pos;
impl Codec<[i32; 3]> for Pos {
    fn read(r: &mut Reader) -> Result<[i32; 3]> {
        Ok(unpack_block_pos(r.i64()?))
    }
    fn write(v: &[i32; 3], w: &mut Writer) {
        w.i64(pack_block_pos(*v))
    }
}
pub fn pack_block_pos(p: [i32; 3]) -> i64 {
    ((i64::from(p[0]) & 0x3FF_FFFF) << 38)
        | ((i64::from(p[2]) & 0x3FF_FFFF) << 12)
        | (i64::from(p[1]) & 0xFFF)
}
pub fn unpack_block_pos(v: i64) -> [i32; 3] {
    [
        (v >> 38) as i32,
        (v << 52 >> 52) as i32,
        (v << 26 >> 38) as i32,
    ]
}
/// ChunkPos packed as x in the low and z in the high 32 bits.
pub struct ChunkPos;
impl Codec<[i32; 2]> for ChunkPos {
    fn read(r: &mut Reader) -> Result<[i32; 2]> {
        let v = r.i64()?;
        Ok([v as i32, (v >> 32) as i32])
    }
    fn write(v: &[i32; 2], w: &mut Writer) {
        w.i64((i64::from(v[0]) & 0xFFFF_FFFF) | (i64::from(v[1]) << 32))
    }
}
/// SectionPos: x (22 bits), z (22 bits), y (20 bits).
pub struct SectionPos;
impl Codec<[i32; 3]> for SectionPos {
    fn read(r: &mut Reader) -> Result<[i32; 3]> {
        let v = r.i64()?;
        Ok([
            (v >> 42) as i32,
            (v << 44 >> 44) as i32,
            (v << 22 >> 42) as i32,
        ])
    }
    fn write(v: &[i32; 3], w: &mut Writer) {
        w.i64(
            ((i64::from(v[0]) & 0x3F_FFFF) << 42)
                | ((i64::from(v[2]) & 0x3F_FFFF) << 20)
                | (i64::from(v[1]) & 0xF_FFFF),
        )
    }
}
/// ByteBufCodecs.BIT_SET: java.util.BitSet as a VarInt-prefixed byte array.
pub struct BitSet;
impl Codec<Vec<u8>> for BitSet {
    fn read(r: &mut Reader) -> Result<Vec<u8>> {
        r.byte_array(r.remaining())
    }
    fn write(v: &Vec<u8>, w: &mut Writer) {
        // BitSet.toByteArray drops trailing zero bytes.
        let len = v.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        w.byte_array(&v[..len])
    }
}
pub fn bit(set: &[u8], i: usize) -> bool {
    set.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 != 0)
}
pub fn set_bit(set: &mut Vec<u8>, i: usize) {
    if set.len() <= i / 8 {
        set.resize(i / 8 + 1, 0);
    }
    set[i / 8] |= 1 << (i % 8);
}
/// LpVec3: a low-precision velocity (Vec3.LP_STREAM_CODEC).
pub struct LpVec3;
impl LpVec3 {
    fn unpack(v: u64) -> f64 {
        ((v & 32767) as f64).min(32766.0) * 2.0 / 32766.0 - 1.0
    }
    fn pack(v: f64) -> u64 {
        ((v * 0.5 + 0.5) * 32766.0).round() as u64
    }
    fn sanitize(v: f64) -> f64 {
        if v.is_nan() {
            0.0
        } else {
            v.clamp(-1.717_986_918_3e10, 1.717_986_918_3e10) // fallback: LpVec3.sanitize
        }
    }
}
impl Codec<[f64; 3]> for LpVec3 {
    fn read(r: &mut Reader) -> Result<[f64; 3]> {
        let lowest = u64::from(r.u8()?);
        if lowest == 0 {
            return Ok([0.0; 3]);
        }
        let middle = u64::from(r.u8()?);
        let highest = u64::from(r.u32()?);
        let buffer = highest << 16 | middle << 8 | lowest;
        let mut scale = lowest & 3;
        if lowest & 4 == 4 {
            scale |= (u64::from(r.varint()? as u32)) << 2;
        }
        let s = scale as f64;
        Ok([
            Self::unpack(buffer >> 3) * s,
            Self::unpack(buffer >> 18) * s,
            Self::unpack(buffer >> 33) * s,
        ])
    }
    fn write(v: &[f64; 3], w: &mut Writer) {
        let [x, y, z] = v.map(Self::sanitize);
        let length = x.abs().max(y.abs()).max(z.abs());
        if length < 3.051_944_088_384_301e-5 {
            w.u8(0);
            return;
        }
        let scale = length.ceil() as u64;
        let partial = scale & 3 != scale;
        let markers = if partial { scale & 3 | 4 } else { scale };
        let s = scale as f64;
        let buffer =
            markers | Self::pack(x / s) << 3 | Self::pack(y / s) << 18 | Self::pack(z / s) << 33;
        w.u8(buffer as u8);
        w.u8((buffer >> 8) as u8);
        w.i32((buffer >> 16) as i32);
        if partial {
            w.varint((scale >> 2) as i32);
        }
    }
}
/// A degree angle sent as a byte (Mth.packDegrees / unpackDegrees).
pub fn pack_degrees(deg: f32) -> i8 {
    (deg * 256.0 / 360.0).floor() as i32 as i8
}
pub fn unpack_degrees(b: i8) -> f32 {
    f32::from(b) * 360.0 / 256.0
}

/// Define a packet struct and its codec from (field: type => codec) triples,
/// like vanilla's `StreamCodec.composite`.
///
/// Downstream callers need a direct `sunrise-core` dependency: this macro expands
/// to `::sunrise_core::vanilla_bytes::Writer`.
#[macro_export]
macro_rules! packet {
    ($(#[$meta:meta])* $name:ident { $($field:ident : $ty:ty => $codec:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq)]
        pub struct $name {
            $(pub $field: $ty),*
        }
        impl $crate::retained::OwnedHeap for $name {
            #[inline]
            fn owned_heap_bytes(&self) -> usize { 0usize $(.saturating_add($crate::retained::OwnedHeap::owned_heap_bytes(&self.$field)))* }
        }
        impl $crate::buf::Codec<$name> for $name {
            #[inline]
            #[allow(unused_variables)]
            fn read(r: &mut $crate::buf::Reader) -> $crate::Result<$name> {
                Ok($name { $($field: <$codec as $crate::buf::Codec<$ty>>::read(r)?),* })
            }
            #[inline]
            #[allow(unused_variables)]
            fn validate(v: &$name) -> $crate::Result<()> {
                $(<$codec as $crate::buf::Codec<$ty>>::validate(&v.$field)?;)*
                Ok(())
            }
            #[inline]
            #[allow(unused_variables)]
            fn validate_with_payload_codecs(
                v: &$name,
                codecs: &$crate::packets::custom_payload::PayloadCodecs,
            ) -> $crate::Result<()> {
                $(<$codec as $crate::buf::Codec<$ty>>::validate_with_payload_codecs(&v.$field, codecs)?;)*
                Ok(())
            }
            #[inline]
            #[allow(unused_variables)]
            fn write(v: &$name, w: &mut ::sunrise_core::vanilla_bytes::Writer) {
                $(<$codec as $crate::buf::Codec<$ty>>::write(&v.$field, w);)*
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A network NBT list of `n` byte tags: one root list plus `n` elements.
    fn byte_list(n: usize) -> Vec<u8> {
        let mut data = vec![9, 1];
        data.extend_from_slice(&(n as i32).to_be_bytes());
        data.resize(data.len() + n, 7);
        data
    }

    #[test]
    fn network_nbt_holds_no_more_tags_than_vanillas_quota_admits() {
        // Vanilla charges each tag at least 8 bytes of its 2 MiB quota (EndTag's size; a byte in a
        // list costs it 13), so it refuses any value with more than 262,144 tags: refused here too,
        // whatever few bytes they take.
        assert_eq!(NBT_MAX_TAGS, 262_144);
        let fits = byte_list(NBT_MAX_TAGS - 1);
        let mut r = Reader::new(&fits);
        match r.nbt().unwrap() {
            Tag::List(values) => assert_eq!(values.len(), NBT_MAX_TAGS - 1),
            other => panic!("{other:?}"),
        }
        assert_eq!(r.remaining(), 0);
        let over = byte_list(NBT_MAX_TAGS);
        assert!(
            over.len() < NBT_QUOTA / 4,
            "a few hundred KB, far under the byte quota"
        );
        let refused = Reader::new(&over).nbt().unwrap_err().to_string();
        assert!(refused.contains("node limit"), "{refused}");
    }

    fn round<T: PartialEq + std::fmt::Debug, C: Codec<T>>(v: T) -> Vec<u8> {
        let mut w = Writer::new();
        C::write(&v, &mut w);
        let mut r = Reader::new(&w.data);
        assert_eq!(C::read(&mut r).unwrap(), v);
        assert_eq!(r.remaining(), 0);
        w.data
    }

    /// `Identifier.STREAM_CODEC` parses with `Identifier.parse`, whose `isValidNamespace`
    /// refuses the namespace `..`; a `..` path and a `.` namespace are valid identifiers.
    #[test]
    fn an_identifier_with_the_namespace_dot_dot_is_refused() {
        let read = |text: &str| {
            let mut w = Writer::new();
            w.string(text);
            Ident::read(&mut Reader::new(&w.data))
        };
        assert!(read("..:stone").is_err());
        assert_eq!(read(".:stone").unwrap(), ".:stone");
        assert_eq!(read("minecraft:..").unwrap(), "minecraft:..");
        assert_eq!(read("stone").unwrap(), "minecraft:stone");
    }

    /// `Ident::read_identifier` decodes identifiers with the default namespace, straight into a
    /// typed identifier (#6064), and refuses past the wire limit like `Ident::read`.
    #[test]
    fn a_typed_identifier_reads_with_the_default_namespace() {
        let wire = |text: &str| {
            let mut w = Writer::new();
            w.string(text);
            w.data
        };
        let read = |text: &str| Ident::read_identifier(&mut Reader::new(&wire(text)));
        for (text, expected) in [
            ("stone", "minecraft:stone"),
            (":stone", "minecraft:stone"),
            ("mod:flag_1", "mod:flag_1"),
            (".:stone", ".:stone"),
            ("minecraft:..", "minecraft:.."),
        ] {
            assert_eq!(read(text).unwrap().as_str(), expected, "{text}");
        }
        for text in ["Bad Style!", "..:stone", "mod:a b"] {
            assert!(read(text).is_err(), "{text}");
        }
        let at_the_limit = format!("a:{}", "a".repeat(32767 - 2));
        assert_eq!(read(&at_the_limit).unwrap().as_str(), at_the_limit);
        assert!(read(&format!("{at_the_limit}a")).is_err());
    }

    #[test]
    fn varint_matches_vanilla_examples() {
        // wiki.vg / VarInt.java examples.
        assert_eq!(round::<i32, VarInt>(0), [0x00]);
        assert_eq!(round::<i32, VarInt>(1), [0x01]);
        assert_eq!(round::<i32, VarInt>(127), [0x7f]);
        assert_eq!(round::<i32, VarInt>(128), [0x80, 0x01]);
        assert_eq!(round::<i32, VarInt>(255), [0xff, 0x01]);
        assert_eq!(round::<i32, VarInt>(25565), [0xdd, 0xc7, 0x01]);
        assert_eq!(round::<i32, VarInt>(2097151), [0xff, 0xff, 0x7f]);
        assert_eq!(
            round::<i32, VarInt>(i32::MAX),
            [0xff, 0xff, 0xff, 0xff, 0x07]
        );
        assert_eq!(round::<i32, VarInt>(-1), [0xff, 0xff, 0xff, 0xff, 0x0f]);
        assert_eq!(
            round::<i32, VarInt>(i32::MIN),
            [0x80, 0x80, 0x80, 0x80, 0x08]
        );
        for v in [0, 1, 127, 128, 16383, 16384, 2097151, 2097152, i32::MAX, -1] {
            assert_eq!(
                sunrise_core::vanilla_bytes::varint_size(v),
                round::<i32, VarInt>(v).len()
            );
        }
        assert!(Reader::new(&[0xff; 6]).varint().is_err());
    }

    #[test]
    fn varlong_matches_vanilla_examples() {
        assert_eq!(round::<i64, VarLong>(0), [0x00]);
        assert_eq!(
            round::<i64, VarLong>(2147483647),
            [0xff, 0xff, 0xff, 0xff, 0x07]
        );
        assert_eq!(
            round::<i64, VarLong>(i64::MAX),
            [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f]
        );
        assert_eq!(
            round::<i64, VarLong>(-1),
            [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]
        );
        assert_eq!(
            round::<i64, VarLong>(i64::MIN),
            [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01]
        );
    }

    #[test]
    fn strings_positions_and_options() {
        assert_eq!(round::<String, Str>("héllo".into()), b"\x06h\xc3\xa9llo");
        let mut w = Writer::new();
        w.string("seventeen chars!!");
        assert!(Reader::new(&w.data).string(16).is_err());
        // Java counts UTF-16 units: 8 emoji are 16 of them, more than 15.
        let mut w = Writer::new();
        w.string(&"😀".repeat(8));
        assert!(Reader::new(&w.data).string(16).is_ok());
        assert!(Reader::new(&w.data).string(15).is_err());
        for p in [
            [0, 0, 0],
            [-1, -64, -1],
            [33_554_431, 2047, -33_554_432],
            [123, -2048, -456],
        ] {
            round::<[i32; 3], Pos>(p);
            assert_eq!(unpack_block_pos(pack_block_pos(p)), p);
        }
        // BlockPos.asLong(1, 2, 3)
        assert_eq!(pack_block_pos([1, 2, 3]), (1 << 38) | (3 << 12) | 2);
        round::<[i32; 3], SectionPos>([-5, -4, 1_000]);
        round::<[i32; 2], ChunkPos>([-7, 12]);
        round::<Option<String>, Opt<Str>>(Some("x".into()));
        round::<Option<String>, Opt<Str>>(None);
        round::<Option<i32>, OptVarInt>(Some(0));
        round::<Vec<i32>, List<VarInt>>(vec![1, 300, -1]);
        round::<u128, Uuid>(0x0123_4567_89ab_cdef_0011_2233_4455_6677);
    }

    #[test]
    fn packet_strings_replace_malformed_utf8_like_java() {
        // Captured from the pinned Utf8String.read, including Java's grouping
        // of encoded surrogates (different from String::from_utf8_lossy).
        for (bytes, expected) in [
            (&b"\xff"[..], "\u{fffd}"),
            (&b"\xed\xa0\x80"[..], "\u{fffd}"),
            (&b"\xed\xa0"[..], "\u{fffd}"),
            (&b"\xe0\x80\x80"[..], "\u{fffd}\u{fffd}\u{fffd}"),
            (&b"\xe2\x82A"[..], "\u{fffd}A"),
            (&b"\xf0\x9f\x98"[..], "\u{fffd}"),
        ] {
            let mut packet = Writer::new();
            packet.byte_array(bytes);
            packet.u8(42);
            let mut reader = Reader::new(&packet.data);
            assert_eq!(reader.string(16).unwrap(), expected, "{bytes:x?}");
            assert_eq!(reader.u8().unwrap(), 42);
        }
    }

    #[test]
    fn replacement_strings_keep_the_length_limits_and_cursor() {
        // Three bytes decode to one replacement, so they fit a one-unit limit.
        let mut reader = Reader::new(b"\x03\xed\xa0\x80");
        assert_eq!(reader.string(1).unwrap(), "\u{fffd}");
        assert_eq!(reader.position(), 4);
        // Two invalid bytes produce two replacements: the decoded limit fails
        // after consuming the string, as Utf8String.read does.
        let mut reader = Reader::new(b"\x02\xff\xff*");
        assert!(reader.string(1).is_err());
        assert_eq!(reader.position(), 3);
        assert_eq!(reader.u8().unwrap(), 42);
        // Encoded length and truncation failures leave the body unread.
        for bytes in [&b"\x04\xff\xff\xff\xff"[..], &b"\x02\xff"[..]] {
            let mut reader = Reader::new(bytes);
            assert!(reader.string(1).is_err());
            assert_eq!(reader.position(), 1);
        }
    }

    #[test]
    fn bitset_drops_trailing_zero_bytes() {
        let mut set = vec![0u8; 4];
        set_bit(&mut set, 3);
        set_bit(&mut set, 9);
        let mut w = Writer::new();
        BitSet::write(&set, &mut w);
        assert_eq!(w.data, [2, 0b1000, 0b10]);
        let read = BitSet::read(&mut Reader::new(&w.data)).unwrap();
        assert!(bit(&read, 3) && bit(&read, 9) && !bit(&read, 4) && !bit(&read, 100));
    }

    #[test]
    fn lp_vec3_round_trips_within_precision() {
        for v in [
            [0.0, 0.0, 0.0],
            [0.1, -0.2, 0.3],
            [1.5, -3.25, 0.0],
            [12.0, 0.0, -40.5],
            [0.0, -3.92, 0.0],
        ] {
            let mut w = Writer::new();
            LpVec3::write(&v, &mut w);
            let back = LpVec3::read(&mut Reader::new(&w.data)).unwrap();
            let scale = v.iter().fold(0.0f64, |m, c| m.max(c.abs())).ceil().max(1.0);
            for i in 0..3 {
                assert!(
                    (back[i] - v[i]).abs() <= scale / 32766.0 * 1.01,
                    "{v:?} -> {back:?}"
                );
            }
        }
        // Zero is a single byte.
        let mut w = Writer::new();
        LpVec3::write(&[0.0, 1e-9, 0.0], &mut w);
        assert_eq!(w.data, [0]);
    }

    #[test]
    fn angles_pack_like_mth() {
        assert_eq!(pack_degrees(90.0), 64);
        assert_eq!(pack_degrees(-90.0), -64);
        assert_eq!(pack_degrees(180.0), -128);
        assert_eq!(unpack_degrees(64), 90.0);
    }

    #[test]
    fn compound_tag_codecs_enforce_optional_and_trusted_policies() {
        use crate::{
            chunk::{BlockEntityInfo, ChunkData, LightData},
            packets::play::{self, Clientbound},
        };
        let mut deep = Tag::Byte(1);
        for _ in 0..515 {
            deep = Tag::Compound(nbt::Compound::from([("child".into(), deep)]));
        }
        let named_end = Tag::Compound(nbt::Compound::from([("bad".into(), Tag::End)]));
        let large = Tag::Compound(nbt::Compound::from([(
            "blob".into(),
            Tag::ByteArray(vec![0; NBT_QUOTA + 64]),
        )]));
        let valid = Tag::Compound(nbt::Compound::from([("k".into(), Tag::Int(7))]));

        // OptionalCompoundTag: End allowed, 2 MiB heap quota, depth 512, no named End.
        assert!(OptionalCompoundTag::validate(&Tag::End).is_ok());
        assert!(OptionalCompoundTag::validate(&valid).is_ok());
        assert!(OptionalCompoundTag::validate(&deep).is_err());
        assert!(OptionalCompoundTag::validate(&named_end).is_err());
        assert!(OptionalCompoundTag::validate(&large).is_err());
        assert!(OptionalCompoundTag::validate(&Tag::Int(1)).is_err());
        round::<Tag, OptionalCompoundTag>(Tag::End);
        round::<Tag, OptionalCompoundTag>(valid.clone());

        let chunk_packet = |tag: Tag| {
            Clientbound::LevelChunkWithLight(play::LevelChunkWithLight {
                x: 0,
                z: 0,
                chunk: ChunkData {
                    heightmaps: Vec::new(),
                    buffer: Vec::new(),
                    block_entities: vec![BlockEntityInfo {
                        packed_xz: 0,
                        y: 64,
                        kind: 0,
                        tag,
                    }],
                },
                light: LightData {
                    sky_mask: Vec::new(),
                    block_mask: Vec::new(),
                    empty_sky_mask: Vec::new(),
                    empty_block_mask: Vec::new(),
                    sky: Vec::new(),
                    block: Vec::new(),
                },
            })
        };
        assert!(chunk_packet(Tag::End).try_encode().is_ok());
        assert!(chunk_packet(valid.clone()).try_encode().is_ok());
        assert!(chunk_packet(deep.clone()).try_encode().is_err());
        assert!(chunk_packet(named_end.clone()).try_encode().is_err());
        assert!(chunk_packet(large.clone()).try_encode().is_err());

        // ListTag.loadList and ByteTag.readAccounted charge 13 heap bytes per entry,
        // even though this list needs only one wire byte per entry.
        let heap_heavy = chunk_packet(Tag::compound([(
            "bytes",
            Tag::List(vec![Tag::Byte(0); 200_000]),
        )]));
        let error = heap_heavy.try_encode().unwrap_err();
        assert!(error.to_string().contains("heap quota exceeded"), "{error}");
        // Deliberately bypass sender validation to exercise the receiver on the same packet.
        let wire = heap_heavy.encode();
        assert!(wire.len() < NBT_QUOTA);
        let mut reader = Reader::new(&wire);
        let id = reader.varint().unwrap();
        let error = Clientbound::decode(id, reader.rest()).unwrap_err();
        assert!(error.to_string().contains("heap quota exceeded"), "{error}");

        // TrustedCompound: non-null compound, unlimited heap, still bounded by depth 512.
        assert!(TrustedCompound::validate(&Tag::End).is_err());
        assert!(TrustedCompound::validate(&deep).is_err());
        assert!(TrustedCompound::validate(&named_end).is_err());
        assert!(TrustedCompound::validate(&valid).is_ok());
        assert!(TrustedCompound::validate(&large).is_ok());
        round::<Tag, TrustedCompound>(valid.clone());
        round::<Tag, TrustedCompound>(large.clone());

        let entity_packet = |tag: Tag| {
            Clientbound::BlockEntityData(play::BlockEntityData {
                pos: [0, 64, 0],
                kind: 0,
                tag,
            })
        };
        assert!(entity_packet(Tag::End).try_encode().is_err());
        assert!(entity_packet(deep).try_encode().is_err());
        assert!(entity_packet(named_end).try_encode().is_err());
        assert!(entity_packet(valid).try_encode().is_ok());
        assert!(entity_packet(large).try_encode().is_ok());
    }
}
