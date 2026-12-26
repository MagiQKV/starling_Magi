//! Portable player profile codecs, NBT helpers, default skins, and `ProfileResolver` seam.
use crate::scoreboard::Comp;

/// `Either<String, UUID>`: the key a `Dynamic` `ResolvableProfile` resolves
/// by (`ResolvableProfile.nameOrId`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NameOrId {
    Name(String),
    Id(u128),
}

/// `GameType.SPECTATOR` id.
pub const SPECTATOR: i32 = 3;

/// One `PlayerInfo` the list can show.
#[derive(Clone, Debug, PartialEq)]
pub struct TabPlayer {
    pub uuid: u128,
    /// `GameProfile.name`: the score holder and team member name.
    pub name: String,
    /// `GameType` id (0 survival, 1 creative, 2 adventure, 3 spectator).
    pub game_mode: i32,
    /// Milliseconds; negative when unknown.
    pub latency: i32,
    /// `tabListDisplayName` as a component (its root style matters: a
    /// spectator's name is made italic at the root).
    pub display_name: Option<Comp>,
    pub list_order: i32,
    pub show_hat: bool,
    /// Skin texture path, e.g. `entity/player/wide/steve`.
    pub skin: String,
}
impl TabPlayer {
    /// A player with the default skin for their UUID.
    pub fn new(uuid: u128, name: impl Into<String>) -> Self {
        Self {
            uuid,
            name: name.into(),
            game_mode: 0,
            latency: 0,
            display_name: None,
            list_order: 0,
            show_hat: true,
            skin: default_skin(uuid).to_owned(),
        }
    }
}

/// `DefaultPlayerSkin.get(UUID)`: the default skin by `UUID.hashCode`.
pub fn default_skin(uuid: u128) -> &'static str {
    const SKINS: [&str; 18] = [
        "entity/player/slim/alex",
        "entity/player/slim/ari",
        "entity/player/slim/efe",
        "entity/player/slim/kai",
        "entity/player/slim/makena",
        "entity/player/slim/noor",
        "entity/player/slim/steve",
        "entity/player/slim/sunny",
        "entity/player/slim/zuri",
        "entity/player/wide/alex",
        "entity/player/wide/ari",
        "entity/player/wide/efe",
        "entity/player/wide/kai",
        "entity/player/wide/makena",
        "entity/player/wide/noor",
        "entity/player/wide/steve",
        "entity/player/wide/sunny",
        "entity/player/wide/zuri",
    ];
    let hilo = ((uuid >> 64) as u64) ^ (uuid as u64);
    let hash = ((hilo >> 32) as i32) ^ (hilo as i32);
    SKINS[hash.rem_euclid(SKINS.len() as i32) as usize]
}

/// `Property.hasSignature` and the services key check, as authlib's
/// `SignatureState`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Signature {
    #[default]
    Unsigned,
    Signed,
    Invalid,
}

/// `MinecraftServicesSessionService.getPropertySignatureState`: verify the raw
/// property value, not its decoded JSON, using only `PROFILE_PROPERTY` keys.
pub fn property_signature(
    value: &str,
    signature: Option<&str>,
    profile_property_keys: &[sunrise_protocol::rsa::RsaPublicKey],
) -> Signature {
    let Some(signature) = signature else {
        return Signature::Unsigned;
    };
    let Some(signature) = base64_decode(signature) else {
        return Signature::Invalid;
    };
    if profile_property_keys.iter().any(|key| {
        key.verify(
            sunrise_protocol::rsa::SignatureHash::Sha1,
            value.as_bytes(),
            &signature,
        )
    }) {
        Signature::Signed
    } else {
        Signature::Invalid
    }
}

/// `MinecraftProfileTextures`: the texture URLs a profile names. Empty when
/// the payload doesn't decode or names a URL outside the allowed domains.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Textures {
    pub skin: Option<String>,
    /// The skin's `metadata.model` is `slim` (`PlayerModelType.SLIM`).
    pub slim: bool,
    pub cape: Option<String>,
    pub elytra: Option<String>,
    pub signature: Signature,
}

/// The `getTexture` endpoint's valid URIs in production's services discovery
/// document (`MinecraftServicesEnvironment.PROD`).
pub const TEXTURE_URIS: [&str; 2] = [
    "https://textures.minecraft.net/texture/{textureId}",
    "http://textures.minecraft.net/texture/{textureId}",
];

/// The `profiles` / `getTexture` endpoint's `validUris` in a discovery
/// document, when it lists any.
pub fn discovery_texture_uris(doc: &serde_json::Value) -> Option<Vec<String>> {
    let uris: Vec<String> = doc
        .pointer("/discovery/profiles/endpoints/getTexture/validUris")?
        .as_array()?
        .iter()
        .filter_map(|u| u.as_str().map(str::to_owned))
        .collect();
    (!uris.is_empty()).then_some(uris)
}

/// `java.util.Base64.getDecoder().decode`.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    use base64::{
        Engine, alphabet,
        engine::{
            DecodePaddingMode,
            general_purpose::{GeneralPurpose, GeneralPurposeConfig},
        },
    };

    // Java's basic decoder allows nonzero unused bits and missing padding,
    // but if an '=' is present the padding quantum must be complete.
    const CONFIG: GeneralPurposeConfig =
        GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true);
    const PADDED: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, CONFIG);
    const UNPADDED: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        CONFIG.with_decode_padding_mode(DecodePaddingMode::RequireNone),
    );
    let engine = if text.ends_with('=') {
        &PADDED
    } else {
        &UNPADDED
    };
    engine.decode(text).ok()
}

/// `unpackTextures(property)`: the textures of a `textures` property's
/// base64 JSON payload.
pub fn unpack(value: &str, signature: Signature, valid_uris: &[impl AsRef<str>]) -> Textures {
    let empty = Textures::default();
    let Some(json) = base64_decode(value)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
    else {
        return empty;
    };
    let Some(textures) = json.get("textures").and_then(|t| t.as_object()) else {
        return empty;
    };
    if textures.is_empty() {
        return empty;
    }
    let mut out = Textures {
        signature,
        ..empty.clone()
    };
    // Authlib's MinecraftServicesSessionService validates every URL in
    // unpackTextures before returning any textures. A bad cape rejects the skin too.
    for (kind, texture) in textures {
        let Some(url) = texture.get("url").and_then(|u| u.as_str()) else {
            return empty;
        };
        let allowed = valid_uris
            .iter()
            .any(|u| url.starts_with(&u.as_ref().replace("{textureId}", "")));
        if !allowed {
            return empty;
        }
        if kind == "SKIN" {
            out.slim = texture
                .get("metadata")
                .and_then(|m| m.get("model"))
                .and_then(|m| m.as_str())
                == Some("slim");
        }
        let slot = match kind.as_str() {
            "SKIN" => &mut out.skin,
            "CAPE" => &mut out.cape,
            "ELYTRA" => &mut out.elytra,
            _ => continue,
        };
        *slot = Some(url.to_owned());
    }
    out
}

/// `ExtraCodecs.PROPERTY_MAP`: at most 16 properties, names in the old map
/// form or entries in the list form (`sizeLimitedListOf(16)`).
const MAX_PROFILE_PROPERTIES: usize = 16;
/// `ExtraCodecs.MAX_PROPERTY_NAME_LENGTH`, in UTF-16 units.
pub const MAX_PROPERTY_NAME_LENGTH: usize = 64;
/// `ExtraCodecs.MAX_PROPERTY_VALUE_LENGTH`, in UTF-16 units.
pub const MAX_PROPERTY_VALUE_LENGTH: usize = 32767;
/// `ExtraCodecs.MAX_PROPERTY_SIGNATURE_LENGTH`, in UTF-16 units.
pub const MAX_PROPERTY_SIGNATURE_LENGTH: usize = 1024;

/// `ClientAsset.ResourceTexture`: a pack texture named by a `PlayerSkin.Patch` field.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceTexture {
    /// Its `id`, e.g. `minecraft:entity/player/wide/steve`.
    pub id: String,
    /// Its `texturePath` (`textures/<path>.png` in the id's namespace).
    pub texture_path: String,
}

/// `PlayerModelType`: the model a profile's skin's patch asks for.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerModelType {
    /// `slim`.
    Slim,
    /// `wide` (the classic model).
    Wide,
}

/// `PlayerSkin.Patch`: per-profile skin overrides decoded by [`skin_patch_nbt`].
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkinPatch {
    /// `body` (`texture` field): pack texture drawn instead of the profile's skin.
    pub texture: Option<ResourceTexture>,
    pub cape: Option<ResourceTexture>,
    pub elytra: Option<ResourceTexture>,
    /// `model`, the decoded `model` field.
    pub model: Option<PlayerModelType>,
}

/// Decoded skull `profile` NBT (`textures`, `Dynamic` key, partial id, `PlayerSkin.Patch`); public for `skull_profile_fixture`.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkullProfile {
    /// The first `textures` value of its properties.
    pub textures: Option<String>,
    /// `ResolvableProfile.Dynamic`'s `nameOrId`: the name or id it is
    /// resolved by, when it has no properties.
    pub dynamic: Option<NameOrId>,
    /// `partialProfile().id()` (`createPartialProfile`): the id, else the
    /// name's offline UUID, else `Util.NIL_UUID`. `PlayerSkinRenderCache`
    /// draws `DefaultPlayerSkin.get` of it until the skin is there.
    pub id: u128,
    /// `skinPatch()`: the profile's own skin, cape, elytra and model.
    pub patch: SkinPatch,
}

/// One profile property as [`property_map_nbt`] reads it, borrowed from the
/// NBT: an `ExtraCodecs.PROPERTY` record, or one value of an old map name
/// (unsigned).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfilePropertyNbt<'a> {
    pub name: &'a sunrise_core::nbt::JavaString,
    pub value: &'a sunrise_core::nbt::JavaString,
    pub signature: Option<&'a sunrise_core::nbt::JavaString>,
}

/// `ExtraCodecs.PROPERTY_MAP` on a profile's `properties` NBT: the
/// properties it keeps, in `PropertyMap` order, and whether it decoded
/// without error (`DataResult.Success`). When it did not, the properties are
/// the error's partial value.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PropertyMapNbt<'a> {
    pub properties: Vec<ProfilePropertyNbt<'a>>,
    pub complete: bool,
}

/// `ExtraCodecs.PROPERTY_MAP` (`Codec.either` of the old unsigned map and the
/// property list) on a profile's `properties` NBT, with DataFixerUpper's
/// partial results. `None` when the result is an error with no partial value.
///
/// - A compound is the map form (`unboundedMap(STRING, STRING.listOf())`, the
///   map validated to at most 16 names). `BaseMapCodec.decode` drops a name
///   whose value is not a list and keeps the rest; a value list keeps its
///   strings and drops its other elements (`ListCodec`). Names with empty
///   lists count toward the 16. Over 16 kept names is an error with no
///   partial value. The map form checks no string lengths.
/// - A list or a typed array is the list form (`PROPERTY.sizeLimitedListOf(16)`):
///   `ListCodec.DecoderState` decodes elements until 16 are kept, skipping the
///   rest, and drops an element that is not a `{name, value}` compound within
///   the `ExtraCodecs.PROPERTY` lengths (name 64, value 32767). A `signature`
///   over 1024 or not a string leaves the property unsigned: the strict
///   optional field's partial value. More than 16 elements is an error that
///   keeps the first 16 decoded. A typed array's elements are numbers, never
///   a property, so an empty one is an empty list.
/// - Anything else is an error with no partial value.
///
/// Allocates the kept properties: decode once, when the profile is loaded.
pub fn property_map_nbt(properties: &sunrise_core::nbt::Tag) -> Option<PropertyMapNbt<'_>> {
    use sunrise_core::nbt::Tag;
    let mut out = PropertyMapNbt {
        properties: Vec::new(),
        complete: true,
    };
    match properties {
        Tag::Compound(map) => {
            let mut names = 0;
            for (name, values) in map.iter() {
                let values: &[Tag] = match values {
                    Tag::List(values) => values,
                    Tag::ByteArray(a) => numbers_as_list(a.is_empty(), &mut out.complete),
                    Tag::IntArray(a) => numbers_as_list(a.is_empty(), &mut out.complete),
                    Tag::LongArray(a) => numbers_as_list(a.is_empty(), &mut out.complete),
                    // Any other tag: `NbtOps.getList` error, no partial value.
                    _ => {
                        out.complete = false;
                        continue;
                    }
                };
                names += 1;
                for value in values {
                    match value {
                        Tag::String(value) => out.properties.push(ProfilePropertyNbt {
                            name,
                            value,
                            signature: None,
                        }),
                        // Any other tag: `NbtOps.getStringValue` error, no partial value.
                        _ => out.complete = false,
                    }
                }
            }
            (names <= MAX_PROFILE_PROPERTIES).then_some(out)
        }
        Tag::List(list) => {
            for element in list {
                if out.properties.len() == MAX_PROFILE_PROPERTIES {
                    break;
                }
                match property_nbt(element) {
                    Some((property, complete)) => {
                        out.properties.push(property);
                        out.complete &= complete;
                    }
                    None => out.complete = false,
                }
            }
            out.complete &= list.len() <= MAX_PROFILE_PROPERTIES;
            Some(out)
        }
        Tag::ByteArray(a) => {
            numbers_as_list(a.is_empty(), &mut out.complete);
            Some(out)
        }
        Tag::IntArray(a) => {
            numbers_as_list(a.is_empty(), &mut out.complete);
            Some(out)
        }
        Tag::LongArray(a) => {
            numbers_as_list(a.is_empty(), &mut out.complete);
            Some(out)
        }
        // Any other tag: `NbtOps.getMap` and `getList` errors, no partial value.
        _ => None,
    }
}

/// A typed array read as a list of strings or properties (`NbtOps.getList`):
/// its elements are numbers, so each one is dropped as an error and the list
/// keeps none.
fn numbers_as_list(empty: bool, complete: &mut bool) -> &'static [sunrise_core::nbt::Tag] {
    *complete &= empty;
    &[]
}

/// `ExtraCodecs.PROPERTY` on one list element: the property and whether it
/// decoded without error, or `None` when the error has no partial value.
fn property_nbt(element: &sunrise_core::nbt::Tag) -> Option<(ProfilePropertyNbt<'_>, bool)> {
    use sunrise_core::nbt::{JavaString, Tag};
    /// `Codec.sizeLimitedString(max)`, in UTF-16 units.
    fn text<'a>(element: &'a Tag, key: &str, max: usize) -> Option<&'a JavaString> {
        match element.get(key) {
            Some(Tag::String(s)) if s.0.len() <= max => Some(s),
            // Absent, any other tag, or too long: an error with no partial value.
            _ => None,
        }
    }
    let name = text(element, "name", MAX_PROPERTY_NAME_LENGTH)?;
    let value = text(element, "value", MAX_PROPERTY_VALUE_LENGTH)?;
    // `optionalFieldOf` is strict: a bad signature is an error whose partial
    // value is no signature.
    let signature = text(element, "signature", MAX_PROPERTY_SIGNATURE_LENGTH);
    let complete = element.get("signature").is_none() || signature.is_some();
    Some((
        ProfilePropertyNbt {
            name,
            value,
            signature,
        },
        complete,
    ))
}

/// `UUIDUtil.CODEC` on NBT: an int stream (`NbtOps.getIntStream`: an int
/// array, or a list or typed array of numbers, each as `Number.intValue`) of
/// exactly 4. The flag is false for a longer stream, which `Util.fixedSize`
/// rejects with its first 4 as the partial value. `None` for anything else.
pub fn uuid_codec_nbt(tag: &sunrise_core::nbt::Tag) -> Option<(u128, bool)> {
    use sunrise_core::nbt::{Tag, numeric_int};
    let mut words = [0i32; 4];
    let mut len = 0;
    let mut push = |word: i32| {
        if let Some(slot) = words.get_mut(len) {
            *slot = word;
        }
        len += 1;
    };
    match tag {
        Tag::IntArray(values) => values.iter().for_each(|&n| push(n)),
        Tag::ByteArray(values) => values.iter().for_each(|&n| push(i32::from(n as i8))),
        Tag::LongArray(values) => values.iter().for_each(|&n| push(n as i32)),
        Tag::List(values) => {
            for value in values {
                push(numeric_int(value)?);
            }
        }
        // Any other tag: `NbtOps.getIntStream` error, no partial value.
        _ => return None,
    }
    (len >= 4).then(|| {
        let id = words
            .iter()
            .fold(0u128, |a, &w| (a << 32) | u128::from(w as u32));
        (id, len == 4)
    })
}

/// A `profile` field as its codec reads it.
#[derive(Clone, Copy)]
enum Field<T> {
    Absent,
    Valid(T),
    /// An error with a partial value (`UUIDUtil.CODEC` on a longer stream).
    Partial(T),
    Invalid,
}
impl<T> Field<T> {
    fn value(self) -> Option<T> {
        match self {
            Self::Valid(v) | Self::Partial(v) => Some(v),
            Self::Absent | Self::Invalid => None,
        }
    }
}

/// `ResolvableProfile.CODEC` on a skull's `profile` NBT, as
/// `SkullBlockEntity.loadAdditional` reads it (`TagValueInput.read`, which
/// keeps an error's partial value), as far as its skin goes. `None` when the
/// skull holds no profile: then it has no texture and is never resolved.
///
/// - A string is `createUnresolved` when `ExtraCodecs.PLAYER_NAME` accepts it,
///   else nothing.
/// - A compound is `Codec.mapEither(STORED_GAME_PROFILE, Partial.MAP_CODEC)`.
///   With no error anywhere, it is the profile. Otherwise `EitherMapCodec`
///   keeps a partial value only when both sides have one: `STORED_GAME_PROFILE`
///   has one only when its required `id` (`UUIDUtil.CODEC`) and `name`
///   (`PLAYER_NAME`) have values, and `Partial.MAP_CODEC`'s strict optional
///   fields always have one (no value for a bad field). So a profile with a
///   bad field is kept only when it has a valid name and an id, with
///   [`property_map_nbt`]'s partial properties (none when they have no
///   partial value). Its `PlayerSkin.Patch` fields never decide it: their
///   strict optional fields always have a partial value.
/// - `ResolvableProfile.create`: Dynamic when it has no properties and
///   exactly one of a name or an id, else Static.
pub fn skull_profile_nbt(profile: &sunrise_core::nbt::Tag) -> Option<SkullProfile> {
    use sunrise_core::nbt::Tag;
    match profile {
        Tag::String(s) => {
            let name = s.to_string_lossy();
            return valid_player_name(&name).then(|| SkullProfile {
                textures: None,
                id: sunrise_protocol::crypto::offline_uuid(&name),
                dynamic: Some(NameOrId::Name(name)),
                patch: SkinPatch::default(),
            });
        }
        Tag::Compound(_) => {}
        // Any other tag: neither `FULL_CODEC` (`NbtOps.getMap`) nor `PLAYER_NAME`
        // decodes it, and neither has a partial value.
        _ => return None,
    }
    let name = match profile.get("name") {
        None => Field::Absent,
        Some(Tag::String(s)) => {
            let name = s.to_string_lossy();
            if valid_player_name(&name) {
                Field::Valid(name)
            } else {
                Field::Invalid
            }
        }
        // Any other tag: `PLAYER_NAME` error, no partial value.
        Some(_) => Field::Invalid,
    };
    let id = match profile.get("id").map(uuid_codec_nbt) {
        None => Field::Absent,
        Some(Some((id, true))) => Field::Valid(id),
        Some(Some((id, false))) => Field::Partial(id),
        Some(None) => Field::Invalid,
    };
    let properties = match profile.get("properties") {
        None => Some(PropertyMapNbt {
            properties: Vec::new(),
            complete: true,
        }),
        Some(properties) => property_map_nbt(properties),
    };
    let complete = !matches!(name, Field::Invalid)
        && matches!(id, Field::Absent | Field::Valid(_))
        && properties.as_ref().is_some_and(|p| p.complete);
    if !complete && !(matches!(name, Field::Valid(_)) && id.value().is_some()) {
        return None;
    }
    // No partial value: the partial of `optionalFieldOf("properties", PropertyMap.EMPTY)`
    // is `EMPTY`.
    let properties = properties.map_or_else(Vec::new, |p| p.properties);
    // `PropertyMap.get("textures")`'s first value.
    let textures = properties
        .iter()
        .find(|p| p.name.0.iter().copied().eq("textures".encode_utf16()))
        .map(|p| p.value.to_string_lossy());
    let (name, id) = (name.value(), id.value());
    // `createPartialProfile`.
    let partial_id = id
        .or_else(|| name.as_deref().map(sunrise_protocol::crypto::offline_uuid))
        .unwrap_or(0);
    let dynamic = match (name, id) {
        (Some(name), None) if properties.is_empty() => Some(NameOrId::Name(name)),
        (None, Some(id)) if properties.is_empty() => Some(NameOrId::Id(id)),
        _ => None,
    };
    Some(SkullProfile {
        textures,
        dynamic,
        id: partial_id,
        patch: skin_patch_nbt(profile),
    })
}

/// `PlayerSkin.Patch.MAP_CODEC` on skull `profile` NBT: strict optional `texture`/`cape`/`elytra`/`model` fields keeping partial values.
pub fn skin_patch_nbt(profile: &sunrise_core::nbt::Tag) -> SkinPatch {
    use sunrise_core::nbt::Tag;
    /// `optionalFieldOf(key)`: the string, or the partial value of its error.
    fn text(profile: &Tag, key: &str) -> Option<String> {
        match profile.get(key) {
            Some(Tag::String(s)) => Some(s.to_string_lossy()),
            // Absent, or any other tag: an error with an empty partial value.
            _ => None,
        }
    }
    let texture = |key| text(profile, key).and_then(|text| resource_texture(&text));
    SkinPatch {
        texture: texture("texture"),
        cape: texture("cape"),
        elytra: texture("elytra"),
        model: match text(profile, "model").as_deref() {
            Some("slim") => Some(PlayerModelType::Slim),
            Some("wide") => Some(PlayerModelType::Wide),
            _ => None,
        },
    }
}

/// `ClientAsset.ResourceTexture.CODEC`: a patch field's resource location.
pub fn resource_texture(text: &str) -> Option<ResourceTexture> {
    let id = sunrise_core::identifier::canonicalize(text.to_owned()).ok()?;
    let (namespace, path) = id.split_once(':')?;
    let texture_path = format!("{namespace}:textures/{path}.png");
    Some(ResourceTexture { id, texture_path })
}

/// `GameProfile` as `fetchProfile` returns it: the account's id, name and
/// property map (its `textures` property is the skin).
#[derive(Clone, Debug)]
pub struct ResolvedProfile {
    pub id: u128,
    pub name: String,
    /// `(name, value, signature)` properties.
    pub properties: Vec<(String, String, Option<String>)>,
}
impl ResolvedProfile {
    /// The `textures` property's value, for consumers that don't require a signed profile.
    pub fn textures(&self) -> Option<&str> {
        self.properties
            .iter()
            .find(|(n, _, _)| n == "textures")
            .map(|(_, value, _)| value.as_str())
    }
}

/// Where a `Dynamic` profile's resolution stands (`resolveProfile`'s future).
#[derive(Clone, Debug)]
pub enum Resolve {
    Pending,
    /// The services' answer: `None` for no profile or no answer, which the
    /// cache holds like any result (`Optional.empty`).
    Done(Option<ResolvedProfile>),
}

/// Portable profile lookup seam (`ProfileResolver.Cached`) for server commands and modding.
pub trait ProfileResolver: Send + Sync {
    fn lookup(&self, query: &NameOrId) -> Resolve;
}

/// `StringUtil.isValidPlayerName` (the check `fetchByName` makes first).
pub fn valid_player_name(name: &str) -> bool {
    name.encode_utf16().count() <= 16 && name.encode_utf16().all(|c| c > 32 && c < 127)
}

/// A UUID with or without dashes.
pub fn parse_uuid(text: &str) -> Option<u128> {
    let hex: String = text.chars().filter(|c| *c != '-').collect();
    (hex.len() == 32)
        .then(|| u128::from_str_radix(&hex, 16).ok())
        .flatten()
}

/// `ResolvableProfile` (an item's `minecraft:profile` component, a skull's
/// `profile` tag): the `textures` property it carries, the key a `Dynamic`
/// profile resolves by, and `partialProfile.id` — the fallback skin's key.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileInfo {
    /// `GameProfile.id` (`DefaultPlayerSkin.get`).
    pub id: u128,
    /// The `textures` property's value, for the insecure head lookup.
    pub textures: Option<String>,
    /// `Dynamic` profiles resolve by name or id.
    pub dynamic: Option<NameOrId>,
}

/// A profile's `id`: `UUIDUtil.CODEC` (an int array of four, or a UUID
/// string).
fn profile_id(v: &serde_json::Value) -> Option<u128> {
    match v {
        serde_json::Value::Array(a) => {
            let ints: Option<Vec<i64>> = a.iter().map(|x| x.as_i64()).collect();
            let i = ints?;
            (i.len() == 4).then(|| {
                ((i[0] as u32 as u128) << 96)
                    | ((i[1] as u32 as u128) << 64)
                    | ((i[2] as u32 as u128) << 32)
                    | i[3] as u32 as u128
            })
        }
        serde_json::Value::String(s) => parse_uuid(s),
        _ => None,
    }
}

/// `ResolvableProfile`'s read of a `profile` value: a bare name is
/// `createUnresolved` (the `PLAYER_NAME` codec's alternative), a compound
/// `name` + `id` + `properties` (`Partial.MAP_CODEC` or a `GameProfile`).
pub fn parse_profile(v: &serde_json::Value) -> ProfileInfo {
    let id = partial_profile_id(v);
    if let serde_json::Value::String(name) = v {
        return ProfileInfo {
            id,
            textures: None,
            dynamic: valid_player_name(name).then(|| NameOrId::Name(name.clone())),
        };
    }
    let name = v.get("name").and_then(|n| n.as_str()).map(str::to_owned);
    let uuid = v.get("id").and_then(profile_id);
    let properties = v.get("properties").and_then(|p| p.as_array());
    let textures = properties
        .into_iter()
        .flatten()
        .find(|p| p.get("name").and_then(|n| n.as_str()) == Some("textures"))
        .and_then(|p| p.get("value")?.as_str().map(str::to_owned));
    // `ResolvableProfile.create`: a Partial is Dynamic with no properties
    // and exactly one of a name or an id.
    let dynamic = (properties.is_none_or(|p| p.is_empty()) && name.is_some() != uuid.is_some())
        .then(|| {
            name.as_deref().map_or_else(
                || NameOrId::Id(uuid.unwrap()),
                |n| NameOrId::Name(n.to_owned()),
            )
        });
    ProfileInfo {
        id,
        textures,
        dynamic,
    }
}

/// [`ProfileInfo::id`] alone, without reading the properties (for drawing
/// and collecting inline heads, which key skins by it):
/// `createPartialProfile`'s id, else the name's offline UUID, else nil.
pub fn partial_profile_id(v: &serde_json::Value) -> u128 {
    if let serde_json::Value::String(name) = v {
        return sunrise_protocol::crypto::offline_uuid(name);
    }
    v.get("id")
        .and_then(profile_id)
        .or_else(|| {
            v.get("name")
                .and_then(|n| n.as_str())
                .map(sunrise_protocol::crypto::offline_uuid)
        })
        .unwrap_or(0)
}

/// `MinecraftProfileTexture.getHash`: the base name of the URL's path.
pub fn texture_hash(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let path = &rest[rest.find('/').unwrap_or(rest.len())..];
    let path = &path[..path.find(['?', '#']).unwrap_or(path.len())];
    let name = &path[path.rfind(['/', '\\']).map_or(0, |i| i + 1)..];
    Some(name[..name.rfind('.').unwrap_or(name.len())].to_owned())
}

/// `SkinManager.TextureCache.registerTexture`: the texture id of a skin,
/// `skins/` and the SHA-1 of its hash's UTF-16 code units.
pub fn skin_location(hash: &str) -> String {
    location("skins/", hash)
}
/// `registerTexture` in the cape cache: `capes/` and the same SHA-1.
pub fn cape_location(hash: &str) -> String {
    location("capes/", hash)
}
pub fn location(prefix: &str, hash: &str) -> String {
    let units: Vec<u8> = hash.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let digest = sha1(&units);
    let mut out = String::from(prefix);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// SHA-1 (FIPS 180-4).
pub fn sha1(data: &[u8]) -> [u8; 20] {
    use sha1::{Digest, Sha1};
    Sha1::digest(data).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `MinecraftServicesDiscoveryService`: another environment's document
    /// names its own texture host; one that lists none names nothing.
    #[test]
    fn texture_uris_come_from_the_discovery_document() {
        use super::{Signature, discovery_texture_uris, unpack};
        let doc = serde_json::json!({"discovery": {"profiles": {"endpoints": {"getTexture": {
            "validUris": ["https://skins.example.org/t/{textureId}"]
        }}}}});
        let uris = discovery_texture_uris(&doc).unwrap();
        assert_eq!(uris, ["https://skins.example.org/t/{textureId}"]);
        // {"textures":{"SKIN":{"url":"https://skins.example.org/t/abc"}}}
        let ours =
            "eyJ0ZXh0dXJlcyI6eyJTS0lOIjp7InVybCI6Imh0dHBzOi8vc2tpbnMuZXhhbXBsZS5vcmcvdC9hYmMifX19";
        assert_eq!(
            unpack(ours, Signature::Signed, &uris).skin.as_deref(),
            Some("https://skins.example.org/t/abc")
        );
        assert_eq!(
            unpack(ours, Signature::Signed, &super::TEXTURE_URIS).skin,
            None
        );
        let none = serde_json::json!({"discovery": {"profiles": {"endpoints": {}}}});
        assert_eq!(discovery_texture_uris(&none), None);
        let empty = serde_json::json!({"discovery": {"profiles": {"endpoints": {"getTexture": {"validUris": []}}}}});
        assert_eq!(discovery_texture_uris(&empty), None);
    }

    /// `MinecraftProfileTexture.getMetadata("model")`: `slim` marks a slim
    /// skin; no metadata is the wide (classic) model.
    #[test]
    fn a_skins_model_comes_from_its_metadata() {
        use super::{Signature, TEXTURE_URIS, unpack};
        let slim = "eyJ0ZXh0dXJlcyI6eyJTS0lOIjp7InVybCI6Imh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYyIsIm1ldGFkYXRhIjp7Im1vZGVsIjoic2xpbSJ9fX19";
        let wide = "eyJ0ZXh0dXJlcyI6eyJTS0lOIjp7InVybCI6Imh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYyJ9fX0=";
        let t = unpack(slim, Signature::Signed, &TEXTURE_URIS);
        assert_eq!(
            t.skin.as_deref(),
            Some("https://textures.minecraft.net/texture/abc")
        );
        assert!(t.slim);
        assert!(!unpack(wide, Signature::Signed, &TEXTURE_URIS).slim);
    }
    /// Authlib's `MinecraftServicesSessionService` rejects the whole profile in
    /// `unpackTextures` when any texture URL is outside the allowed origins.
    #[test]
    fn unpack_rejects_the_skin_when_another_texture_is_rejected() {
        use super::{Signature, TEXTURE_URIS, unpack};
        let mixed = "eyJ0ZXh0dXJlcyI6IHsiU0tJTiI6IHsidXJsIjogImh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL3NraW4xIn0sICJDQVBFIjogeyJ1cmwiOiAiaHR0cHM6Ly9ldmlsLmV4YW1wbGUvdGV4dHVyZS9jYXBlMSJ9fX0=";
        let t = unpack(mixed, Signature::Unsigned, &TEXTURE_URIS);
        assert_eq!(t, super::Textures::default());
    }
    #[test]
    fn profiles_parse_like_resolvable_profiles() {
        use super::{NameOrId, parse_profile};
        // A bare name is `createUnresolved`: dynamic by name, and its partial
        // id is the name's offline UUID.
        let p = parse_profile(&serde_json::json!("Notch"));
        assert_eq!(p.dynamic, Some(NameOrId::Name("Notch".into())));
        assert_eq!(p.id, sunrise_protocol::crypto::offline_uuid("Notch"));
        assert!(p.textures.is_none());
        // A name-only compound resolves the same way.
        let p = parse_profile(&serde_json::json!({"name": "Notch"}));
        assert_eq!(p.dynamic, Some(NameOrId::Name("Notch".into())));
        // An id-only compound resolves by id (int array or UUID string).
        let id = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef_u128;
        let ints: Vec<i64> = [
            (id >> 96) as i32 as i64,
            (id >> 64) as i32 as i64,
            (id >> 32) as i32 as i64,
            id as i32 as i64,
        ]
        .into();
        let p = parse_profile(&serde_json::json!({"id": ints}));
        assert_eq!(p.dynamic, Some(NameOrId::Id(id)));
        let p = parse_profile(&serde_json::json!({"id": "01234567-89ab-cdef-0123-4567abcdef00"}));
        assert_eq!(
            p.dynamic,
            Some(NameOrId::Id(0x0123_4567_89ab_cdef_0123_4567_abcd_ef00))
        );
        // Name and id but no properties is Static: it never resolves, and its
        // default skin keys off the id.
        let p = parse_profile(&serde_json::json!({"name": "Notch", "id": ints}));
        assert!(p.dynamic.is_none());
        assert_eq!(p.id, id);
        // A `textures` property makes it Static (unsigned and signed).
        let p = parse_profile(&serde_json::json!({
            "properties": [{"name": "textures", "value": "v"}]
        }));
        assert!(p.dynamic.is_none());
        assert_eq!(p.textures.as_deref(), Some("v"));
        let p = parse_profile(&serde_json::json!({
            "properties": [{"name": "textures", "value": "v", "signature": "s"}]
        }));
        assert_eq!(p.textures.as_deref(), Some("v"));
        // Empty properties leave it dynamic.
        let p = parse_profile(&serde_json::json!({"name": "Notch", "properties": []}));
        assert_eq!(p.dynamic, Some(NameOrId::Name("Notch".into())));
    }

    /// The skin URL a skull downloads: its first `textures` value, unpacked.
    fn skull_url(profile: &sunrise_core::nbt::Tag) -> Option<String> {
        let value = super::skull_profile_nbt(profile)?.textures?;
        unpack(&value, Signature::Unsigned, &TEXTURE_URIS).skin
    }

    #[test]
    fn skull_block_entity_profiles_supply_head_skins() {
        let value = "eyJ0ZXh0dXJlcyI6IHsiU0tJTiI6IHsidXJsIjogImh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYzEyMyJ9fX0=";
        let profile = sunrise_core::nbt::parse_snbt(&format!(
            r#"{{name:"T",id:[I;-158327916,1572358581,-2125825222,-487948715],properties:[{{name:"textures",value:"{value}"}}]}}"#
        ))
        .unwrap()
        .0;
        assert_eq!(
            skull_url(&profile).as_deref(),
            Some("https://textures.minecraft.net/texture/abc123")
        );
        let decoded = super::skull_profile_nbt(&profile).unwrap();
        assert_eq!(decoded.id, 0xf690_1b94_5db8_49b5_814a_7b3a_e2ea_7e55);
        let skin = crate::chunk::block_entity::SkullSkin::of(&profile).unwrap();
        assert_eq!(skin.fallback, "entity/player/slim/zuri");
        // A name-only profile (a string tag) has no properties: no url, and
        // its partial id is the name's offline UUID.
        let named = sunrise_core::nbt::Tag::String("T".into());
        assert_eq!(skull_url(&named), None);
        assert_eq!(
            super::skull_profile_nbt(&named).map(|p| p.id),
            Some(0x9508_1d17_71d0_3a0e_8648_7f4a_ab50_6a15)
        );
        // UUIDUtil.CODEC reads no string: a uuid string drops the profile.
        let text_id = sunrise_core::nbt::parse_snbt(
            r#"{name:"T",id:"e843a1f4-0000-0001-0000-000200000003"}"#,
        )
        .unwrap()
        .0;
        assert_eq!(super::skull_profile_nbt(&text_id), None);
    }

    /// `ExtraCodecs.PROPERTY_MAP` also reads the old unsigned map form,
    /// `properties:{textures:["..."]}`, which `/setblock` and structure or
    /// world NBT keep as written: a skull with it shows its texture, and is
    /// Static rather than resolved by name (sunrise-org/sunrise#7106).
    #[test]
    fn skull_profiles_with_map_form_properties_supply_head_skins() {
        use super::skull_profile_nbt;
        let value = "eyJ0ZXh0dXJlcyI6IHsiU0tJTiI6IHsidXJsIjogImh0dHBzOi8vdGV4dHVyZXMubWluZWNyYWZ0Lm5ldC90ZXh0dXJlL2FiYzEyMyJ9fX0=";
        let url = Some("https://textures.minecraft.net/texture/abc123");
        let nbt = |snbt: &str| sunrise_core::nbt::parse_snbt(snbt).unwrap().0;
        let dynamic =
            |profile: &sunrise_core::nbt::Tag| skull_profile_nbt(profile).unwrap().dynamic;
        // Texture property only.
        let only = nbt(&format!(r#"{{properties:{{textures:["{value}"]}}}}"#));
        assert_eq!(skull_url(&only).as_deref(), url);
        assert_eq!(dynamic(&only), None);
        let skin = crate::chunk::block_entity::SkullSkin::of(&only).unwrap();
        assert_eq!(
            skin.download.as_ref().map(|(u, _)| u.as_str()),
            url,
            "the placed skull downloads the property's skin"
        );
        assert_eq!(skin.dynamic, None);
        // With a name (and another property before it): still Static, so it
        // is never looked up by name, and the textures value is found.
        let named = nbt(&format!(
            r#"{{name:"Notch",properties:{{other:["x"],textures:["{value}"]}}}}"#
        ));
        assert_eq!(skull_url(&named).as_deref(), url);
        assert_eq!(dynamic(&named), None);
        // An empty map (or empty value lists) is no property: a name-only
        // profile stays Dynamic.
        for empty in [
            r#"{name:"Notch",properties:{}}"#,
            r#"{name:"Notch",properties:{textures:[]}}"#,
        ] {
            assert_eq!(
                dynamic(&nbt(empty)),
                Some(NameOrId::Name("Notch".into())),
                "{empty}"
            );
        }
        // Unchanged: the list form, and a name-only string.
        let listed = nbt(&format!(
            r#"{{properties:[{{name:"textures",value:"{value}"}}]}}"#
        ));
        assert_eq!(skull_url(&listed).as_deref(), url);
        assert_eq!(
            dynamic(&sunrise_core::nbt::Tag::String("Notch".into())),
            Some(NameOrId::Name("Notch".into()))
        );
    }

    /// `SkullBlockEntity.loadAdditional` keeps what `ResolvableProfile.CODEC`
    /// decodes, an error's partial value included (`TagValueInput.read`). A
    /// profile with an error in its name, id or properties is kept only with
    /// a valid name and id (`EitherMapCodec` needs a partial
    /// `STORED_GAME_PROFILE`), with the
    /// properties `ExtraCodecs.PROPERTY_MAP` keeps: the first 16 list
    /// entries that decode, or the map names whose values are lists. Without
    /// both, the skull holds no profile: no texture and no name lookup. The
    /// same cases run against vanilla 26.3 in
    /// tools/test_skull_profile_parity.py.
    #[test]
    fn skull_profiles_keep_what_the_codec_keeps_of_a_bad_profile() {
        use super::{SkullProfile, skull_profile_nbt};
        let v = "dGV4dHVyZXM=";
        let nbt = |snbt: &str| sunrise_core::nbt::parse_snbt(snbt).unwrap().0;
        let id = "id:[I;1,2,3,4],";
        let entries = |n: usize| -> Vec<String> {
            (0..n)
                .map(|i| format!(r#"{{name:"p{i}",value:"x"}}"#))
                .collect()
        };
        let names = |n: usize| -> Vec<String> { (0..n).map(|i| format!("p{i}:[]")).collect() };
        let list = |owner: &str, first: &str, others: usize| {
            let mut all = vec![first.to_owned()];
            all.extend(entries(others));
            nbt(&format!(
                r#"{{{owner}name:"T",properties:[{}]}}"#,
                all.join(",")
            ))
        };
        let map = |owner: &str, first: &str, others: usize| {
            let mut all = vec![first.to_owned()];
            all.extend(names(others));
            nbt(&format!(
                r#"{{{owner}name:"T",properties:{{{}}}}}"#,
                all.join(",")
            ))
        };
        let textures = format!(r#"{{name:"textures",value:"{v}"}}"#);
        let map_textures = format!(r#"textures:["{v}"]"#);
        // The partial profile's id: the id when there is one, else the
        // offline UUID of "T" (UUID.nameUUIDFromBytes("OfflinePlayer:T")).
        let (named_t, id_1234) = (
            0x9508_1d17_71d0_3a0e_8648_7f4a_ab50_6a15_u128,
            0x0000_0001_0000_0002_0000_0003_0000_0004_u128,
        );
        let kept = |id: u128, textures: Option<&str>, dynamic: Option<NameOrId>| {
            Some(SkullProfile {
                textures: textures.map(str::to_owned),
                dynamic,
                id,
                patch: super::SkinPatch::default(),
            })
        };
        let by_name = || Some(NameOrId::Name("T".into()));
        let long = "a".repeat(32768);
        let cases: Vec<(String, sunrise_core::nbt::Tag, Option<SkullProfile>)> = vec![
            // 16 properties are read; a 17th is an error that keeps the
            // first 16 only with a name and an id.
            (
                "list 16".into(),
                list("", &textures, 15),
                kept(named_t, Some(v), None),
            ),
            ("list 17".into(), list("", &textures, 16), None),
            (
                "list 17 id".into(),
                list(id, &textures, 16),
                kept(id_1234, Some(v), None),
            ),
            (
                "map 16".into(),
                map("", &map_textures, 15),
                kept(named_t, Some(v), None),
            ),
            ("map 17".into(), map("", &map_textures, 16), None),
            // Over 16 map names has no partial: a named profile with an id
            // is kept without properties.
            (
                "map 17 id".into(),
                map(id, &map_textures, 16),
                kept(id_1234, None, None),
            ),
            // A bad list element or map entry is dropped.
            ("bad element".into(), list("", r#"{name:"x"}"#, 0), None),
            (
                "bad element id".into(),
                nbt(&format!(
                    r#"{{{id}name:"T",properties:[{{name:"x"}},{textures}]}}"#
                )),
                kept(id_1234, Some(v), None),
            ),
            (
                "bad entry".into(),
                nbt(&format!(
                    r#"{{name:"T",properties:{{{map_textures},bad:"x"}}}}"#
                )),
                None,
            ),
            (
                "bad entry id".into(),
                nbt(&format!(
                    r#"{{{id}name:"T",properties:{{{map_textures},bad:"x"}}}}"#
                )),
                kept(id_1234, Some(v), None),
            ),
            // ExtraCodecs.PROPERTY's lengths: an over-long value drops the
            // property; an unsigned map value has no limit.
            (
                "long value".into(),
                nbt(&format!(
                    r#"{{name:"T",properties:[{{name:"textures",value:"{long}"}}]}}"#
                )),
                None,
            ),
            (
                "long value id".into(),
                nbt(&format!(
                    r#"{{{id}name:"T",properties:[{{name:"textures",value:"{long}"}}]}}"#
                )),
                kept(id_1234, None, None),
            ),
            (
                "long map value".into(),
                nbt(&format!(
                    r#"{{name:"T",properties:{{textures:["{long}"]}}}}"#
                )),
                kept(named_t, Some(long.as_str()), None),
            ),
            // A bad signature leaves the property unsigned, as an error.
            (
                "bad signature".into(),
                nbt(&format!(
                    r#"{{name:"T",properties:[{{name:"textures",value:"{v}",signature:1}}]}}"#
                )),
                None,
            ),
            (
                "bad signature id".into(),
                nbt(&format!(
                    r#"{{{id}name:"T",properties:[{{name:"textures",value:"{v}",signature:1}}]}}"#
                )),
                kept(id_1234, Some(v), None),
            ),
            // ExtraCodecs.PLAYER_NAME.
            (
                "invalid name".into(),
                nbt(&format!(
                    r#"{{name:"bad name!",properties:{{{map_textures}}}}}"#
                )),
                None,
            ),
            (
                "invalid name only".into(),
                nbt(r#"{name:"bad name!"}"#),
                None,
            ),
            (
                "invalid bare name".into(),
                sunrise_core::nbt::Tag::String("bad name!".into()),
                None,
            ),
            ("number name".into(), nbt("{name:1}"), None),
            // UUIDUtil.CODEC: exactly 4 ints; more keeps the first 4 as an
            // error, which a name lets the profile keep.
            (
                "short id".into(),
                nbt(&format!("{{id:[I;1,2,3],properties:{{{map_textures}}}}}")),
                None,
            ),
            (
                "string id".into(),
                nbt(r#"{name:"T",id:"00000001-0000-0002-0000-000300000004"}"#),
                None,
            ),
            ("long id".into(), nbt("{id:[I;1,2,3,4,5]}"), None),
            (
                "long id named".into(),
                nbt(r#"{name:"T",id:[I;1,2,3,4,5]}"#),
                kept(id_1234, None, None),
            ),
            (
                "id list".into(),
                nbt("{id:[1,2,3,4]}"),
                kept(
                    id_1234,
                    None,
                    Some(NameOrId::Id(0x0000_0001_0000_0002_0000_0003_0000_0004)),
                ),
            ),
            // An empty typed array is an empty list.
            (
                "empty array map value".into(),
                nbt(r#"{name:"T",properties:{textures:[B;]}}"#),
                kept(named_t, None, by_name()),
            ),
            (
                "empty array".into(),
                nbt(r#"{name:"T",properties:[I;]}"#),
                kept(named_t, None, by_name()),
            ),
            (
                "number array".into(),
                nbt(r#"{name:"T",properties:[I;1]}"#),
                None,
            ),
            (
                "not a map".into(),
                nbt(r#"{name:"T",properties:"x"}"#),
                None,
            ),
        ];
        for (case, profile, expected) in cases {
            let decoded = skull_profile_nbt(&profile);
            assert_eq!(decoded, expected, "{case}");
            // A dropped profile leaves the skull with no skin at all, so it
            // draws as a head with no profile (`SkullBlockRenderer` with a
            // null owner); a kept one falls back to `DefaultPlayerSkin.get`
            // of its partial id.
            let skull = crate::chunk::block_entity::Skull::new(Some(profile), None, None);
            match &expected {
                None => assert!(skull.skin.is_none(), "{case}"),
                Some(expected) => {
                    let skin = skull.skin.as_ref().unwrap();
                    assert_eq!(skin.dynamic, expected.dynamic, "{case}");
                    // DefaultPlayerSkin.get(id): floorMod(UUID.hashCode, 18).
                    let fallback = match expected.id {
                        id if id == named_t => "entity/player/slim/efe",
                        id if id == id_1234 => "entity/player/slim/makena",
                        id => panic!("no fallback pinned for {id:032x}"),
                    };
                    assert_eq!(skin.fallback, fallback, "{case}");
                }
            }
        }
        // `{}` is kept, with neither a name nor an id: `Util.NIL_UUID`, whose
        // `DefaultPlayerSkin.get` is index 0.
        let empty = crate::chunk::block_entity::Skull::new(Some(nbt("{}")), None, None);
        assert_eq!(
            empty.skin.map(|skin| skin.fallback),
            Some("entity/player/slim/alex")
        );
    }

    /// Verifies `PlayerSkin.Patch.MAP_CODEC` decoding and partial-value retention on skull profiles.
    #[test]
    fn skull_profiles_decode_their_skin_patch_fields() {
        use super::{
            PlayerModelType, ResourceTexture, SkinPatch, skin_patch_nbt, skull_profile_nbt,
        };
        let nbt = |snbt: &str| sunrise_core::nbt::parse_snbt(snbt).unwrap().0;
        let rt = |namespace: &str, path: &str| ResourceTexture {
            id: format!("{namespace}:{path}"),
            texture_path: format!("{namespace}:textures/{path}.png"),
        };
        let patch = |snbt: &str| skin_patch_nbt(&nbt(snbt));
        let texture_only = |texture: Option<ResourceTexture>| SkinPatch {
            texture,
            ..SkinPatch::default()
        };
        let cases = [
            ("{}", SkinPatch::default()),
            // `Identifier.CODEC`: omitted/empty namespace defaults to `minecraft`, empty path allowed.
            (
                r#"{texture:"foo"}"#,
                texture_only(Some(rt("minecraft", "foo"))),
            ),
            (
                r#"{texture:"minecraft:foo/bar"}"#,
                texture_only(Some(rt("minecraft", "foo/bar"))),
            ),
            (
                r#"{texture:":foo"}"#,
                texture_only(Some(rt("minecraft", "foo"))),
            ),
            (
                r#"{texture:"ns:path"}"#,
                texture_only(Some(rt("ns", "path"))),
            ),
            (r#"{texture:"foo:"}"#, texture_only(Some(rt("foo", "")))),
            (r#"{texture:""}"#, texture_only(Some(rt("minecraft", "")))),
            // Invalid characters, `..` namespace, extra `:`, or non-string drop only that texture.
            (r#"{texture:"Not An Id!"}"#, SkinPatch::default()),
            (r#"{texture:"MineCraft:foo"}"#, SkinPatch::default()),
            (r#"{texture:"a:b:c"}"#, SkinPatch::default()),
            (r#"{texture:"..:foo"}"#, SkinPatch::default()),
            (r#"{texture:1}"#, SkinPatch::default()),
            (r#"{texture:{}}"#, SkinPatch::default()),
            // `PlayerModelType.CODEC`: exactly `slim` or `wide`.
            (
                r#"{model:"slim"}"#,
                SkinPatch {
                    model: Some(PlayerModelType::Slim),
                    ..SkinPatch::default()
                },
            ),
            (
                r#"{model:"wide"}"#,
                SkinPatch {
                    model: Some(PlayerModelType::Wide),
                    ..SkinPatch::default()
                },
            ),
            (r#"{model:"classic"}"#, SkinPatch::default()),
            (r#"{model:"SLIM"}"#, SkinPatch::default()),
            (r#"{model:""}"#, SkinPatch::default()),
            (r#"{model:1}"#, SkinPatch::default()),
            // Every field decodes, and an unknown key is ignored.
            (
                r#"{texture:"t",cape:"c",elytra:"e",model:"slim",unknown:1}"#,
                SkinPatch {
                    texture: Some(rt("minecraft", "t")),
                    cape: Some(rt("minecraft", "c")),
                    elytra: Some(rt("minecraft", "e")),
                    model: Some(PlayerModelType::Slim),
                },
            ),
            // One bad field drops alone while valid siblings stay.
            (
                r#"{texture:"bad id",cape:"cap",elytra:1,model:"wide"}"#,
                SkinPatch {
                    texture: None,
                    cape: Some(rt("minecraft", "cap")),
                    elytra: None,
                    model: Some(PlayerModelType::Wide),
                },
            ),
        ];
        for (snbt, expected) in cases {
            assert_eq!(patch(snbt), expected, "{snbt}");
        }
        // A bad patch field never drops the profile (`TagValueInput.read` keeps partial values).
        for bad in [
            r#"{name:"T",texture:"Not An Id!"}"#,
            r#"{name:"T",texture:1}"#,
            r#"{name:"T",model:"x"}"#,
        ] {
            let profile = nbt(bad);
            let decoded = skull_profile_nbt(&profile).unwrap_or_else(|| panic!("{bad}"));
            assert_eq!(decoded.dynamic, Some(NameOrId::Name("T".into())), "{bad}");
            assert_eq!(decoded.patch, SkinPatch::default(), "{bad}");
            let skin = crate::chunk::block_entity::SkullSkin::of(&profile).unwrap();
            assert_eq!(skin.texture, None, "{bad}");
            assert_eq!(skin.dynamic, Some(NameOrId::Name("T".into())), "{bad}");
            assert_eq!(skin.fallback, "entity/player/slim/efe", "{bad}");
        }
        // A static profile with an id is kept too, with an empty patch.
        let static_bad = nbt(r#"{id:[I;1,2,3,4],name:"T",cape:1}"#);
        assert_eq!(
            skull_profile_nbt(&static_bad).map(|p| p.patch),
            Some(SkinPatch::default())
        );
        // `SkullSkin::of` draws the decoded body, not the text as written.
        let good = nbt(
            r#"{name:"T",texture:"entity/player/wide/steve",cape:"cape",elytra:"elytra",model:"slim"}"#,
        );
        let decoded = skull_profile_nbt(&good).unwrap();
        assert_eq!(
            decoded.patch.texture,
            Some(rt("minecraft", "entity/player/wide/steve"))
        );
        let skin = crate::chunk::block_entity::SkullSkin::of(&good).unwrap();
        assert_eq!(skin.texture, decoded.patch.texture);
        assert_eq!(skin.download, None);
        // The placed skull carries the same decoded patch (`Skull::new`).
        let placed = crate::chunk::block_entity::Skull::new(Some(good), None, None)
            .skin
            .unwrap();
        assert_eq!(placed.texture, skin.texture);
        assert_eq!(placed.dynamic, skin.dynamic);
        // The string form (`createUnresolved`) has no patch fields.
        let named = sunrise_core::nbt::Tag::String("T".into());
        assert_eq!(
            skull_profile_nbt(&named).map(|p| p.patch),
            Some(SkinPatch::default())
        );
    }

    /// The one `ExtraCodecs.PROPERTY_MAP` decoder: what it keeps and whether
    /// it decoded whole (a mod's text profile accepts only that).
    #[test]
    fn the_property_map_decoder_reports_partial_values() {
        use super::property_map_nbt;
        let nbt = |snbt: &str| sunrise_core::nbt::parse_snbt(snbt).unwrap().0;
        let read = |snbt: &str| {
            property_map_nbt(&nbt(snbt)).map(|p| {
                let kept: Vec<(String, String, Option<String>)> = p
                    .properties
                    .iter()
                    .map(|p| {
                        (
                            p.name.to_string_lossy(),
                            p.value.to_string_lossy(),
                            p.signature.map(|s| s.to_string_lossy()),
                        )
                    })
                    .collect();
                (kept, p.complete)
            })
        };
        let p = |name: &str, value: &str, signature: Option<&str>| {
            (
                name.to_owned(),
                value.to_owned(),
                signature.map(str::to_owned),
            )
        };
        assert_eq!(
            read(r#"[{name:"a",value:"1",signature:"s"},{name:"b",value:"2"}]"#),
            Some((vec![p("a", "1", Some("s")), p("b", "2", None)], true))
        );
        assert_eq!(
            read(r#"{a:["1","2"],b:[]}"#),
            Some((vec![p("a", "1", None), p("a", "2", None)], true))
        );
        assert_eq!(
            read(r#"[{name:"a"},{name:"b",value:"2",signature:3}]"#),
            Some((vec![p("b", "2", None)], false))
        );
        assert_eq!(
            read(r#"{a:["1"],b:"x"}"#),
            Some((vec![p("a", "1", None)], false))
        );
        let seventeen: Vec<String> = (0..17)
            .map(|i| format!(r#"{{name:"p{i}",value:"x"}}"#))
            .collect();
        let (kept, complete) = read(&format!("[{}]", seventeen.join(","))).unwrap();
        assert_eq!(kept.len(), 16);
        assert_eq!(kept[15], p("p15", "x", None));
        assert!(!complete);
        assert_eq!(read("[B;]"), Some((vec![], true)));
        assert_eq!(read("[L;1]"), Some((vec![], false)));
        assert_eq!(read(r#""x""#), None);
        let names: Vec<String> = (0..17).map(|i| format!("p{i}:[]")).collect();
        assert_eq!(read(&format!("{{{}}}", names.join(","))), None);
    }

    /// Drawing and collecting inline heads key skins by the partial
    /// profile's id alone (`createPartialProfile`: the id, else the name's
    /// offline UUID, else nil), without reading the properties.
    #[test]
    fn a_profiles_partial_id_is_read_without_its_properties() {
        use super::partial_profile_id;
        // UUID.nameUUIDFromBytes("OfflinePlayer:Notch").
        let notch = 0xb50a_d385_829d_3141_a216_7e7d_7539_ba7f_u128;
        let id = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef_u128;
        let many: serde_json::Map<String, serde_json::Value> = (0..17)
            .map(|i| (format!("p{i}"), serde_json::json!([])))
            .collect();
        for (v, expected) in [
            (serde_json::json!("Notch"), notch),
            (serde_json::json!({"name": "Notch"}), notch),
            (
                serde_json::json!({"id": "01234567-89ab-cdef-0123-456789abcdef"}),
                id,
            ),
            (
                serde_json::json!({"name": "Notch", "id": "0123456789abcdef0123456789abcdef"}),
                id,
            ),
            (
                serde_json::json!({"name": "Notch", "properties": {"textures": ["abc"]}}),
                notch,
            ),
            (
                serde_json::json!({"name": "Notch", "properties": many}),
                notch,
            ),
            (serde_json::json!({}), 0),
        ] {
            assert_eq!(partial_profile_id(&v), expected, "{v}");
        }
    }

    #[test]
    fn sha1_and_base64() {
        let hex: String = sha1(b"abc").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(base64_decode("aGk=").unwrap(), b"hi");
        assert_eq!(base64_decode("aGk").unwrap(), b"hi");
        assert!(base64_decode("a").is_none());
        assert!(base64_decode("aGk=x").is_none());
        assert_eq!(
            texture_hash("http://textures.minecraft.net/texture/abc.png?x=1").unwrap(),
            "abc"
        );
    }

    #[test]
    fn base64_padding_and_unused_bits_match_the_jdk_basic_decoder() {
        // Observed with Java 25.0.5's Base64.getDecoder(). Unused low bits
        // in the final sextet don't contribute to the decoded output.
        for text in ["aGm=", "aGm"] {
            assert_eq!(base64_decode(text).as_deref(), Some(b"hi".as_slice()));
        }
        for text in ["Zh=", "Zh===", "Z h==", "Zg==\n"] {
            assert!(base64_decode(text).is_none(), "{text:?}");
        }
        assert_eq!(base64_decode("Zh==").as_deref(), Some(b"f".as_slice()));
        assert_eq!(base64_decode("Zh").as_deref(), Some(b"f".as_slice()));
    }
}
