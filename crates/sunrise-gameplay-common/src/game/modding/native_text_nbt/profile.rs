use super::{Error, id, optional, s, string, uuid, uuid_tag};
use mod_api::text::{TextProfile, TextProfileProperty};
use sunrise_core::nbt::{Compound, Tag};
// `valid_player_name` is `ExtraCodecs.PLAYER_NAME`.
use sunrise_level::profile_lookup::valid_player_name as valid_profile_name;
use sunrise_sim::api_text::valid_profile_property;
use sunrise_world::profile_codec::property_map_nbt;

// ResolvableProfile also reads the PlayerSkin.Patch fields, which have no
// dedicated API member. Only those known fields cross in profile metadata.
fn skin_patch(tag: &Tag) -> Option<Compound> {
    let mut out = Compound::new();
    for key in ["texture", "cape", "elytra"] {
        if let Some(value) = optional(tag, key, id)? {
            out.insert(key.into(), s(&value));
        }
    }
    if let Some(model) = optional(tag, "model", |v| {
        string(v).filter(|s| matches!(s.as_str(), "slim" | "wide"))
    })? {
        out.insert("model".into(), s(&model));
    }
    Some(out)
}

pub(super) fn decode(tag: &Tag) -> Option<TextProfile> {
    let name = |v: &Tag| string(v).filter(|name| valid_profile_name(name));
    let mut profile = TextProfile::default();
    match tag {
        Tag::String(_) => profile.name = Some(name(tag)?),
        Tag::Compound(_) => {
            profile.name = optional(tag, "name", name)?;
            profile.id = optional(tag, "id", uuid)?;
            profile.metadata = Tag::Compound(skin_patch(tag)?);
            // ExtraCodecs.PROPERTY_MAP, the old unsigned map or the property
            // list. This decode keeps only a profile the codec accepts whole.
            if let Some(properties) = tag.get("properties") {
                let decoded = property_map_nbt(properties).filter(|p| p.complete)?;
                for p in decoded.properties {
                    let mut property = TextProfileProperty::default();
                    property.name = p.name.to_string().ok()?;
                    property.value = p.value.to_string().ok()?;
                    property.signature = match p.signature {
                        Some(signature) => Some(signature.to_string().ok()?),
                        None => None,
                    };
                    profile.properties.push(property);
                }
            }
        }
        _ => return None,
    }
    Some(profile)
}

pub(super) fn encode(profile: &TextProfile) -> Result<Tag, Error> {
    let mut fields = skin_patch(&profile.metadata).ok_or(Error::Malformed)?;
    if let Some(name) = &profile.name {
        if !valid_profile_name(name) {
            return Err(Error::Malformed);
        }
        fields.insert("name".into(), s(name));
    }
    if let Some(id) = profile.id {
        fields.insert("id".into(), uuid_tag(id));
    }
    if !profile.properties.is_empty() {
        if profile.properties.len() > 16 {
            return Err(Error::Malformed);
        }
        // The encoder's right branch is always the property-record list.
        // PropertyMap is an ordered multimap: group records by first name occurrence.
        let mut groups: Vec<(&str, Vec<Tag>)> = Vec::new();
        for property in &profile.properties {
            let (name, value, signature) = (
                &property.name,
                &property.value,
                property.signature.as_deref(),
            );
            if !valid_profile_property(name, value, signature) {
                return Err(Error::Malformed);
            }
            let record = Tag::compound(
                [("name", s(name)), ("value", s(value))]
                    .into_iter()
                    .chain(signature.map(|signature| ("signature", s(signature)))),
            );
            if let Some((_, group)) = groups.iter_mut().find(|(key, _)| *key == name) {
                group.push(record);
            } else {
                groups.push((name, vec![record]));
            }
        }
        fields.insert(
            "properties".into(),
            Tag::List(groups.into_iter().flat_map(|(_, group)| group).collect()),
        );
    }
    Ok(Tag::Compound(fields))
}
