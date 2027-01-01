use sunrise_sim::mobs::MobSyncedRef;

/// `Entity.DATA_CUSTOM_NAME` of a mob named `name`: its slot component with its style (a name
/// summoned or set as `{text: "..", color: "red"}` keeps its colour), else the plain text.
pub fn name_component(synced: MobSyncedRef<'_>, name: &str) -> sunrise_core::nbt::Tag {
    synced
        .custom_name()
        .cloned()
        .unwrap_or_else(|| sunrise_protocol::text::literal(name))
}
