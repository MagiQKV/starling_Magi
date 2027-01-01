use mod_api::{__private::entity_types as vt, EntityId};
use std::{error::Error, io::Write};
use sunrise_client::display_render::TextDisplayData;
use sunrise_core::{
    LevelKey,
    geometry::{Aabb, Vec3},
};
use sunrise_protocol::{entity_data::Value, ids, packets::play::Clientbound};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    classes_generated::kind_spec,
    cold::ColdBase,
    entity_store::EntityStore,
    level_lifetime::LevelLives,
    occupant::ClientOccupant,
    synced::write::SyncedHost,
};

/// A text display replica's render data after `values` are written into its store slots.
pub fn display_data(values: &[(u8, i32, Value)]) -> Result<TextDisplayData, Box<dyn Error>> {
    let mut store =
        EntityStore::<ClientOccupant>::new(LevelLives::default().open(LevelKey::OVERWORLD));
    let at = Vec3::ZERO;
    let base = EntityBase::new(
        EntityId::new(1).unwrap(),
        vt::TEXT_DISPLAY,
        [0; 4],
        at,
        DEFAULT_MAX_AIR,
    );
    let key = store
        .edit()
        .spawn(base, ColdBase::new(), Aabb::new(at, at), false)
        .map_err(|_| "text display replica id clashed")?;
    let slots = kind_spec(vt::TEXT_DISPLAY)
        .ok_or("text display has no layout")?
        .layout
        .slots;
    for (index, serializer, value) in values {
        let slot = slots
            .iter()
            .find(|slot| slot.index == *index)
            .ok_or_else(|| format!("unknown slot {index}"))?;
        if slot.serializer != *serializer {
            return Err(format!(
                "slot {index} serializer {serializer} != {}",
                slot.serializer
            )
            .into());
        }
        SyncedHost::write_plain(&mut store, ClientOccupant(key), *index, value.clone())
            .ok_or_else(|| format!("slot {index} rejected its value"))?;
    }
    let edit = store.edit();
    let body = edit
        .body(key)
        .and_then(|body| body.display_body())
        .ok_or("text display body missing")?;
    Ok(TextDisplayData::from_slots(body.display(), body.text()))
}

pub fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = crate::args().collect();
    let mut out = std::fs::File::create(&args[2])?;
    for line in std::fs::read_to_string(&args[1])?.lines() {
        let input: serde_json::Value = serde_json::from_str(line)?;
        let hex = input["wire"].as_str().unwrap();
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<Result<_, _>>()?;
        let Clientbound::SetEntityData(packet) =
            Clientbound::decode(ids::play::clientbound::SET_ENTITY_DATA, &bytes)?
        else {
            unreachable!()
        };
        let display = display_data(&packet.values)?;
        if let Some(angles) = input["angles"].as_array() {
            let a: Vec<_> = angles.iter().map(|v| v.as_f64().unwrap() as f32).collect();
            writeln!(
                out,
                "{}",
                serde_json::to_string(&display.matrix([a[0], a[1]], [a[2], a[3]]).to_cols_array())?
            )?;
            continue;
        }
        let mut state = serde_json::to_value(&display)?;
        state["text"] = display.text.plain().into();
        state["alignment"] = format!("{:?}", display.align()).to_uppercase().into();
        writeln!(out, "{}", state)?;
    }
    Ok(())
}
