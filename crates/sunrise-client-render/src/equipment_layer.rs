//! Client equipment layers: `EquipmentClientInfo` layer types, strict asset decoding and sprite names.

use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use sunrise_game_data::identifier::parse_identifier_parts;

/// `EquipmentClientInfo.LayerType`: the folder under `textures/entity/equipment/` and the key in an asset's `layers`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LayerType {
    Humanoid,
    HumanoidLeggings,
    HumanoidBaby,
    Wings,
    WolfBody,
    HorseBody,
    LlamaBody,
    PigSaddle,
    StriderSaddle,
    CamelSaddle,
    CamelHuskSaddle,
    HorseSaddle,
    DonkeySaddle,
    MuleSaddle,
    ZombieHorseSaddle,
    SkeletonHorseSaddle,
    HappyGhastBody,
    NautilusSaddle,
    NautilusBody,
}

impl LayerType {
    pub const ALL: [LayerType; 19] = [
        LayerType::Humanoid,
        LayerType::HumanoidLeggings,
        LayerType::HumanoidBaby,
        LayerType::Wings,
        LayerType::WolfBody,
        LayerType::HorseBody,
        LayerType::LlamaBody,
        LayerType::PigSaddle,
        LayerType::StriderSaddle,
        LayerType::CamelSaddle,
        LayerType::CamelHuskSaddle,
        LayerType::HorseSaddle,
        LayerType::DonkeySaddle,
        LayerType::MuleSaddle,
        LayerType::ZombieHorseSaddle,
        LayerType::SkeletonHorseSaddle,
        LayerType::HappyGhastBody,
        LayerType::NautilusSaddle,
        LayerType::NautilusBody,
    ];

    /// `getSerializedName`.
    pub const fn name(self) -> &'static str {
        match self {
            LayerType::Humanoid => "humanoid",
            LayerType::HumanoidLeggings => "humanoid_leggings",
            LayerType::HumanoidBaby => "humanoid_baby",
            LayerType::Wings => "wings",
            LayerType::WolfBody => "wolf_body",
            LayerType::HorseBody => "horse_body",
            LayerType::LlamaBody => "llama_body",
            LayerType::PigSaddle => "pig_saddle",
            LayerType::StriderSaddle => "strider_saddle",
            LayerType::CamelSaddle => "camel_saddle",
            LayerType::CamelHuskSaddle => "camel_husk_saddle",
            LayerType::HorseSaddle => "horse_saddle",
            LayerType::DonkeySaddle => "donkey_saddle",
            LayerType::MuleSaddle => "mule_saddle",
            LayerType::ZombieHorseSaddle => "zombie_horse_saddle",
            LayerType::SkeletonHorseSaddle => "skeleton_horse_saddle",
            LayerType::HappyGhastBody => "happy_ghast_body",
            LayerType::NautilusSaddle => "nautilus_saddle",
            LayerType::NautilusBody => "nautilus_body",
        }
    }

    pub fn from_name(name: &str) -> Option<LayerType> {
        LayerType::ALL.into_iter().find(|t| t.name() == name)
    }

    /// The atlas sprite of `texture` (an identifier) on this layer type.
    pub fn sprite(self, texture: &str) -> Option<String> {
        let (namespace, path) = parse_identifier_parts(texture)?;
        let kind = self.name();
        Some(match namespace {
            "minecraft" => format!("entity/equipment/{kind}/{path}"),
            other => format!("{other}:entity/equipment/{kind}/{path}"),
        })
    }
}

/// `EquipmentClientInfo.Layer`, its texture resolved to the atlas sprite of its layer type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EquipmentLayer {
    pub sprite: String,
    pub dyeable: bool,
    pub color_when_undyed: Option<u32>,
    pub use_player_texture: bool,
}

/// A decoded equipment asset: its layers per type (`EquipmentClientInfo.layers`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EquipmentLayers {
    pub layers: BTreeMap<LayerType, Vec<EquipmentLayer>>,
}

impl EquipmentLayers {
    /// `getLayers`: none for a type the asset lacks.
    pub fn get(&self, kind: LayerType) -> &[EquipmentLayer] {
        self.layers.get(&kind).map_or(&[], Vec::as_slice)
    }
}

/// Why an equipment asset was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EquipmentLayerError(String);

impl fmt::Display for EquipmentLayerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EquipmentLayerError {}

fn refuse<T>(message: String) -> Result<T, EquipmentLayerError> {
    Err(EquipmentLayerError(message))
}

fn object<'a>(value: &'a Value, what: &str) -> Result<&'a Map<String, Value>, EquipmentLayerError> {
    match value.as_object() {
        Some(map) => Ok(map),
        None => refuse(format!("{what} is not an object")),
    }
}

/// `ExtraCodecs.RGB_COLOR_CODEC`: an int or three floats, opaque.
fn rgb(value: &Value, what: &str) -> Result<u32, EquipmentLayerError> {
    if let Some(int) = value.as_i64() {
        return Ok(int as u32 & 0xFF_FFFF);
    }
    let Some([r, g, b]) = value.as_array().map(Vec::as_slice) else {
        return refuse(format!("{what} is neither an int nor three floats"));
    };
    let mut packed = 0u32;
    for channel in [r, g, b] {
        let Some(f) = channel.as_f64() else {
            return refuse(format!("{what} has a non-number channel"));
        };
        packed = packed << 8 | (f as f32 * 255.0).floor() as i32 as u32 & 0xFF;
    }
    Ok(packed)
}

fn decode_layer(kind: LayerType, value: &Value) -> Result<EquipmentLayer, EquipmentLayerError> {
    let what = format!("a `{}` layer", kind.name());
    let layer = object(value, &what)?;
    let Some(texture) = layer.get("texture").and_then(Value::as_str) else {
        return refuse(format!("{what} lacks a string `texture`"));
    };
    let Some(sprite) = kind.sprite(texture) else {
        return refuse(format!("{what} texture `{texture}` is not an identifier"));
    };
    let (dyeable, color_when_undyed) = match layer.get("dyeable") {
        None => (false, None),
        Some(dyeable) => {
            let dyeable = object(dyeable, &format!("the `dyeable` of {what}"))?;
            let color = dyeable
                .get("color_when_undyed")
                .map(|c| rgb(c, &format!("the `color_when_undyed` of {what}")))
                .transpose()?;
            (true, color)
        }
    };
    let use_player_texture = match layer.get("use_player_texture") {
        None => false,
        Some(flag) => match flag.as_bool() {
            Some(flag) => flag,
            None => return refuse(format!("the `use_player_texture` of {what} is not a bool")),
        },
    };
    Ok(EquipmentLayer {
        sprite,
        dyeable,
        color_when_undyed,
        use_player_texture,
    })
}

/// `EquipmentClientInfo.CODEC`'s `layers`: a non-empty map of known layer types to non-empty layer lists.
pub fn decode(asset: &Value) -> Result<EquipmentLayers, EquipmentLayerError> {
    let root = object(asset, "the equipment asset")?;
    let Some(layers) = root.get("layers") else {
        return refuse("the equipment asset lacks `layers`".to_owned());
    };
    let layers = object(layers, "`layers`")?;
    if layers.is_empty() {
        return refuse("`layers` is empty".to_owned());
    }
    let mut decoded = BTreeMap::new();
    for (name, list) in layers {
        let Some(kind) = LayerType::from_name(name) else {
            return refuse(format!("`{name}` is not a layer type"));
        };
        let Some(list) = list.as_array() else {
            return refuse(format!("the `{name}` layers are not a list"));
        };
        if list.is_empty() {
            return refuse(format!("the `{name}` layers are empty"));
        }
        let list = list
            .iter()
            .map(|layer| decode_layer(kind, layer))
            .collect::<Result<Vec<_>, _>>()?;
        decoded.insert(kind, list);
    }
    Ok(EquipmentLayers { layers: decoded })
}
