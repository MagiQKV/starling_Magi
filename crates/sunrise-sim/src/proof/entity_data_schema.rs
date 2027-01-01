//! The generated `KINDS` layouts, Player row included, against the 26.3 `SynchedEntityData` recording.
#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use mod_api::EntityId;
    use sunrise_core::LevelKey;
    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_core::vanilla_bytes::Writer;
    use sunrise_protocol::buf::{Codec, Reader};
    use sunrise_protocol::entity_data::{
        EntityData, PaintingHolder, PaintingVariant, Particle, ParticleData, Particles, Profile,
        Value, serializer,
    };
    use sunrise_protocol::item::Stack;
    use sunrise_protocol::text::literal;

    use crate::lan::PlayerKey;
    use crate::lan::player_record::{BodyGuard, PlayerBody};
    use crate::lan::track::{DataEntry, pack_entity_non_default, pack_player_non_default};
    use crate::store::base::{DEFAULT_MAX_AIR, EntityBase};
    use crate::store::classes_generated::{
        DefaultValue, EqRule, KINDS, KindSpec, SlotSpec, kind_spec,
    };
    use crate::store::cold::ColdBase;
    use crate::store::entity_store::{EntityStore, PlayerSyncedBody, ServerEdit};
    use crate::store::level_lifetime::{LevelLives, LevelRegistryPin};
    use crate::store::occupant::ServerOccupant;
    use crate::store::owner::ServerDirectory;
    use crate::store::synced::identity::IdentifiedSlotMut;
    use crate::store::synced::receive::{
        ReceiveCallbacks, SyncedReceiveTarget, SyncedWireValue, WireSyncedEntry, apply_entity_data,
        assign_wire_identified,
    };
    use crate::store::synced::types::ENTITY_EFFECT_PARTICLE_ID;
    use crate::store::synced::write::SyncedHost;

    type Store = EntityStore<ServerOccupant>;

    fn recorded_serializers() -> serde_json::Map<String, serde_json::Value> {
        let dir = std::env::var("SUNRISE_NETWORK_WITNESS_DIR").expect(
            "SUNRISE_NETWORK_WITNESS_DIR must be set (run via tools/test_network_parity.py)",
        );
        let path = std::path::Path::new(&dir).join("entity_data.json");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let mut witness: serde_json::Value = serde_json::from_str(&text).unwrap();
        match witness["entity_type_serializers"].take() {
            serde_json::Value::Object(map) => map,
            other => panic!("entity_type_serializers object in entity_data.json, got {other}"),
        }
    }

    fn serializer_ids(kind: &str, value: &serde_json::Value) -> Vec<i32> {
        value
            .as_array()
            .unwrap_or_else(|| panic!("{kind}: recorded serializers must be an array"))
            .iter()
            .map(|v| {
                let id = v
                    .as_i64()
                    .unwrap_or_else(|| panic!("{kind}: serializer id {v} is not an integer"));
                i32::try_from(id).unwrap_or_else(|_| panic!("{kind}: serializer id {id}"))
            })
            .collect()
    }

    fn assert_layout_matches(spec: &'static KindSpec, recorded: &[i32]) {
        let layout = spec.layout;
        let actual: Vec<i32> = layout.slots.iter().map(|s| s.serializer).collect();
        assert_eq!(actual, recorded, "{}: serializer ids", spec.id);
        assert_eq!(
            layout.defaults.len(),
            layout.slots.len(),
            "{}: one default per slot",
            spec.id
        );
        for (pos, slot) in layout.slots.iter().enumerate() {
            assert_eq!(usize::from(slot.index), pos, "{}: slot order", spec.id);
            assert!(
                spec.has_class(slot.declaring),
                "{}: slot {} declared by {:?} outside the lineage",
                spec.id,
                slot.index,
                slot.declaring
            );
        }
        assert!(
            kind_spec(spec.kind).is_some_and(|found| std::ptr::eq(found, spec)),
            "{}: kind_spec must resolve to its KINDS row",
            spec.id
        );
    }

    fn id_default(kind: &str, slot: &SlotSpec, default: DefaultValue) -> Option<i32> {
        match default {
            DefaultValue::Pose(d)
            | DefaultValue::HumanoidArm(d)
            | DefaultValue::Direction(d)
            | DefaultValue::DyeColor(d)
            | DefaultValue::EnumId(d) => Some(i32::from(d)),
            DefaultValue::OptEmpty | DefaultValue::BlockState("minecraft:air") => Some(0),
            DefaultValue::BlockState(_) | DefaultValue::RegistryDefault(_) => None,
            other => panic!(
                "{kind}: slot {} holds an id with default {other:?}",
                slot.index
            ),
        }
    }

    fn mismatch(kind: &str, slot: &SlotSpec, default: DefaultValue) -> ! {
        panic!(
            "{kind}: slot {} serializer {} has default {default:?}",
            slot.index, slot.serializer
        )
    }

    fn effect_particle() -> Particle {
        Particle {
            id: ENTITY_EFFECT_PARTICLE_ID,
            data: Some(ParticleData::Color(0x7f33_66cc)),
        }
    }

    fn non_default(kind: &str, slot: &SlotSpec, default: DefaultValue) -> Value {
        match slot.serializer {
            serializer::BYTE => match default {
                DefaultValue::Byte(d) => Value::Byte(d ^ 1),
                _ => mismatch(kind, slot, default),
            },
            serializer::INT => match default {
                DefaultValue::Int(d) => Value::Int(d.wrapping_add(7)),
                _ => mismatch(kind, slot, default),
            },
            serializer::LONG => match default {
                DefaultValue::Long(d) => Value::Long(d.wrapping_add(7)),
                _ => mismatch(kind, slot, default),
            },
            serializer::FLOAT => match default {
                DefaultValue::Float(d) => Value::Float(d + 1.5),
                _ => mismatch(kind, slot, default),
            },
            serializer::BOOLEAN => match default {
                DefaultValue::Bool(d) => Value::Bool(!d),
                _ => mismatch(kind, slot, default),
            },
            serializer::STRING => match default {
                DefaultValue::Str(d) => Value::String(format!("{d}say sunrise")),
                _ => mismatch(kind, slot, default),
            },
            serializer::COMPONENT => Value::Text(literal("sunrise proof")),
            serializer::OPTIONAL_COMPONENT => Value::OptText(Some(literal("sunrise proof"))),
            serializer::ITEM_STACK => Value::Item(Some(Stack::new(1, 3))),
            serializer::ROTATIONS | serializer::VECTOR3 => match default {
                DefaultValue::Rotations(d) | DefaultValue::Vec3f(d) => {
                    Value::Floats(d.iter().map(|x| x + 1.5).collect())
                }
                _ => mismatch(kind, slot, default),
            },
            serializer::QUATERNION => match default {
                DefaultValue::Quatf(d) => Value::Floats(d.iter().map(|x| x + 0.25).collect()),
                _ => mismatch(kind, slot, default),
            },
            serializer::BLOCK_POS => match default {
                DefaultValue::BlockPos([x, y, z]) => Value::Pos([x + 1, y + 2, z + 3]),
                _ => mismatch(kind, slot, default),
            },
            serializer::OPTIONAL_BLOCK_POS => Value::OptPos(Some([1, 2, 3])),
            serializer::OPTIONAL_LIVING_ENTITY_REFERENCE => {
                Value::OptUuid(Some(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef))
            }
            serializer::VILLAGER_DATA => Value::Ids(vec![1, 2, 3]),
            serializer::PARTICLE => Value::Particle(effect_particle()),
            serializer::PARTICLES => Value::Particles(Particles::from(vec![
                effect_particle(),
                Particle { id: 0, data: None },
            ])),
            serializer::PAINTING_VARIANT => {
                Value::PaintingVariant(PaintingHolder::Direct(PaintingVariant {
                    width: 2,
                    height: 1,
                    asset_id: "minecraft:aztec".to_owned(),
                    title: None,
                    author: None,
                }))
            }
            serializer::RESOLVABLE_PROFILE => Value::Profile(Profile {
                name: Some("Sunrise".to_owned()),
                slim: Some(true),
                ..Profile::default()
            }),
            serializer::OPTIONAL_BLOCK_STATE
            | serializer::DIRECTION
            | serializer::OPTIONAL_UNSIGNED_INT
            | serializer::POSE
            | serializer::CAT_VARIANT..=serializer::ZOMBIE_NAUTILUS_VARIANT
            | serializer::SNIFFER_STATE..=serializer::WEATHERING_COPPER_STATE
            | serializer::BLOCK_STATE
            | serializer::HUMANOID_ARM
            | serializer::DYE_COLOR => {
                let current = id_default(kind, slot, default);
                Value::Id(if current == Some(1) { 0 } else { 1 })
            }
            other => panic!(
                "{kind}: slot {} has no synced slot type for serializer {other}",
                slot.index
            ),
        }
    }

    struct Harness {
        lives: LevelLives,
        dir: ServerDirectory,
        store: Store,
        next_id: u32,
    }

    impl Harness {
        fn new() -> Self {
            let mut lives = LevelLives::default();
            let lifetime = lives.open(LevelKey::OVERWORLD);
            Self {
                lives,
                dir: ServerDirectory::default(),
                store: Store::new(lifetime),
                next_id: 0,
            }
        }

        fn direct(&mut self) -> ServerEdit<'_> {
            let pin = self
                .lives
                .pin(self.store.lifetime())
                .expect("open instance");
            self.store.edit_server_direct(&mut self.dir, pin)
        }

        fn admit(&mut self, spec: &KindSpec) -> ServerOccupant {
            self.next_id += 1;
            let raw = self.next_id;
            if spec.traits.is_player {
                let body = PlayerBody {
                    key: PlayerKey::from_parts(raw, NonZeroU32::MIN),
                    guard: BodyGuard::FIRST,
                };
                self.direct()
                    .register_player_body(body, PlayerSyncedBody::new())
                    .expect("register player body");
                return ServerOccupant::Player(body);
            }
            let pos = Vec3::new(f64::from(raw), 64.0, 0.0);
            let base = EntityBase::new(
                EntityId::new(raw).expect("nonzero entity id"),
                spec.kind,
                [0, 0, 0, raw as i32],
                pos,
                DEFAULT_MAX_AIR,
            );
            let bounds = Aabb::new(pos, pos.add_vector(Vec3::new(0.5, 0.5, 0.5)));
            let key = self
                .direct()
                .spawn(base, ColdBase::new(), bounds, false)
                .unwrap_or_else(|e| panic!("{}: spawn refused: {e:?}", spec.id));
            ServerOccupant::Entity(key)
        }

        fn pack_non_default(&self, at: ServerOccupant) -> Vec<DataEntry> {
            let mut out = Vec::new();
            match at {
                ServerOccupant::Entity(key) => pack_entity_non_default(&self.store, key, &mut out),
                ServerOccupant::Player(body) => {
                    pack_player_non_default(&self.store, body, &mut out)
                }
            }
            out
        }
    }

    struct StoreTarget<'a> {
        store: &'a mut Store,
        at: ServerOccupant,
        spec: &'static KindSpec,
    }

    impl StoreTarget<'_> {
        fn slot(&self, index: u8) -> Option<&'static SlotSpec> {
            self.spec.layout.slots.iter().find(|s| s.index == index)
        }
    }

    impl SyncedReceiveTarget for StoreTarget<'_> {
        fn serializer_of(&self, index: u8) -> Option<i32> {
            self.slot(index).map(|s| s.serializer)
        }

        fn assign_wire(&mut self, index: u8, value: SyncedWireValue) -> bool {
            let Some(spec) = self.slot(index) else {
                return false;
            };
            match spec.eq {
                EqRule::Equals => {
                    SyncedHost::write_plain(&mut *self.store, self.at, index, value).is_some()
                }
                EqRule::Identity => {
                    match SyncedHost::identified_slot_mut(&mut *self.store, self.at, index) {
                        Some(IdentifiedSlotMut::ItemStack(held)) => {
                            assign_wire_identified(held, value)
                        }
                        Some(IdentifiedSlotMut::Particle(held)) => {
                            assign_wire_identified(held, value)
                        }
                        Some(IdentifiedSlotMut::Particles(held)) => {
                            assign_wire_identified(held, value)
                        }
                        None => false,
                    }
                }
            }
        }
    }

    #[derive(Default)]
    struct Assigned {
        order: Vec<u8>,
        batches: u32,
    }

    impl<T: SyncedReceiveTarget + ?Sized> ReceiveCallbacks<T> for Assigned {
        fn on_assign(&mut self, _: &mut T, index: u8) {
            self.order.push(index);
        }

        fn on_batch_end(&mut self, _: &mut T) {
            self.batches += 1;
        }
    }

    fn through_wire(kind: &str, entries: &[DataEntry]) -> Vec<WireSyncedEntry> {
        let sent: Vec<(u8, i32, Value)> = entries
            .iter()
            .map(|e| (e.index, e.serializer, e.value.clone()))
            .collect();
        let mut w = Writer::new();
        EntityData::write(&sent, &mut w);
        let mut r = Reader::new(&w.data);
        let decoded = EntityData::read(&mut r)
            .unwrap_or_else(|e| panic!("{kind}: decode of the packed entries failed: {e:?}"));
        assert_eq!(
            r.remaining(),
            0,
            "{kind}: trailing bytes after the entry list"
        );
        assert_eq!(decoded, sent, "{kind}: wire round trip");
        decoded
            .into_iter()
            .map(|(index, serializer, value)| WireSyncedEntry {
                index,
                serializer,
                value,
            })
            .collect()
    }

    fn assert_round_trip(h: &mut Harness, spec: &'static KindSpec) {
        let sender = h.admit(spec);
        let receiver = h.admit(spec);
        let layout = spec.layout;
        let mut written = Vec::with_capacity(layout.slots.len());
        {
            let mut target = StoreTarget {
                store: &mut h.store,
                at: sender,
                spec,
            };
            for (slot, default) in layout.slots.iter().zip(layout.defaults) {
                let value = non_default(spec.id, slot, *default);
                written.push(value.clone());
                assert!(
                    target.assign_wire(slot.index, value),
                    "{}: slot {} refused its non-default value",
                    spec.id,
                    slot.index
                );
            }
        }
        let sent = h.pack_non_default(sender);
        let expected: Vec<DataEntry> = layout
            .slots
            .iter()
            .zip(written)
            .map(|(slot, value)| DataEntry {
                index: slot.index,
                serializer: slot.serializer,
                value,
            })
            .collect();
        assert_eq!(
            sent, expected,
            "{}: pack_non_default of every slot set",
            spec.id
        );
        let wire = through_wire(spec.id, &sent);
        let mut assigned = Assigned::default();
        let mut target = StoreTarget {
            store: &mut h.store,
            at: receiver,
            spec,
        };
        apply_entity_data(&mut target, wire, &mut assigned)
            .unwrap_or_else(|e| panic!("{}: apply refused: {e:?}", spec.id));
        let order: Vec<u8> = layout.slots.iter().map(|s| s.index).collect();
        assert_eq!(
            assigned.order, order,
            "{}: on_assign in packet order",
            spec.id
        );
        assert_eq!(assigned.batches, 1, "{}: one batch end", spec.id);
        assert_eq!(
            h.pack_non_default(receiver),
            sent,
            "{}: pack -> wire -> apply",
            spec.id
        );
    }

    #[test]
    #[ignore = "daily"]
    fn entity_data_schema_matches_26_3() {
        let recorded = recorded_serializers();
        assert_eq!(
            KINDS.len(),
            recorded.len(),
            "entity type count mismatch between KINDS and the 26.3 recording"
        );
        let player: Vec<&str> = KINDS
            .iter()
            .filter(|s| s.traits.is_player)
            .map(|s| s.id)
            .collect();
        assert_eq!(player, ["minecraft:player"], "KINDS carries one Player row");
        for spec in &KINDS {
            let ids = recorded
                .get(spec.id)
                .unwrap_or_else(|| panic!("extra entity type in KINDS: {}", spec.id));
            assert_layout_matches(spec, &serializer_ids(spec.id, ids));
        }
        for kind in recorded.keys() {
            assert!(
                KINDS.iter().any(|s| s.id == kind.as_str()),
                "missing entity type from the 26.3 recording: {kind}"
            );
        }
        let mut h = Harness::new();
        for spec in &KINDS {
            assert_round_trip(&mut h, spec);
        }
    }
}
