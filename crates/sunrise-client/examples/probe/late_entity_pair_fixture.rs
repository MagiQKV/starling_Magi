//! Late trident pairing and subsequent updates through the production tracker.
use mod_api::__private::entity_types;
use std::io::Write;
use sunrise_client::{
    Result,
    lan::{
        Body,
        entity::{Entities, FixtureRow, TrackFixture, Tracker, Viewer},
        track::DataEntry,
    },
};
use sunrise_protocol::{
    buf::Reader,
    entity_data::{Value, serializer},
    packets::play::Clientbound as C,
};

fn dump(out: &mut impl Write, index: usize, phase: &str, packets: &mut Vec<Body>) -> Result<()> {
    let mut encoded = Vec::new();
    for bytes in packets.drain(..) {
        let mut r = Reader::new(&bytes);
        let id = r.varint()?;
        let payload = r.rest();
        let name = match C::decode(id, payload)? {
            C::BundleDelimiter(_) => continue,
            C::AddEntity(_) => "add",
            C::SetEntityMotion(_) => "motion",
            C::MoveEntityPosRot(_) => "posrot",
            C::SetEntityData(_) => "data",
            other => panic!("unexpected late-pair packet {other:?}"),
        };
        let hex: String = payload.iter().map(|b| format!("{b:02x}")).collect();
        encoded.push(format!("{name}:{hex}"));
    }
    writeln!(out, "{index} {phase} {}", encoded.join(","))?;
    Ok(())
}

pub fn main() -> Result<()> {
    let args: Vec<String> = crate::args().collect();
    let kind: i32 = args[1].parse()?;
    let mut out = std::io::BufWriter::new(std::fs::File::create(&args[2])?);
    writeln!(out, "type {kind}")?;
    let mut index = 0;
    for position in [[0.5, 65.5, 0.5], [-0.123456789, 64.125, -0.5]] {
        for velocity in [[0.25, 0.0, 0.0], [0.0; 3], [0.25, -0.5, 0.125]] {
            for landed in [false, true] {
                let mut level = Entities::default();
                let mut tracker = Tracker::default();
                let mut packets = Vec::new();
                let chunks = [(0, 0), (-1, -1), (0, -1), (-1, 0)].into_iter().collect();
                let mut viewers = [Viewer {
                    entity_id: 1,
                    sunrise: true,
                    general_entity: false,
                    attachment_sender: None,
                    spectator: false,
                    permission: 0,
                    moved: false,
                    position: [0.5, 64.0, 0.5],
                    view_distance: 10,
                    chunks: &chunks,
                    sources: None,
                    far: &[],
                    tracker: &mut tracker,
                    out: &mut packets,
                }];
                level.tick(&[], &mut TrackFixture::new(), &mut viewers, None, |_, _| {
                    Some(kind)
                });
                let mut world = TrackFixture::new().with(
                    FixtureRow::new(37, 37, entity_types::TRIDENT)
                        .at(position)
                        .moving(velocity),
                );
                let present = world.keys();
                level.pair_after_tick(
                    &present,
                    &mut world,
                    &sunrise_mod_runtime::attachments::SharedCodecContext::empty(),
                    &mut viewers,
                    None,
                    |_, _| Some(kind),
                );
                dump(&mut out, index, "pair", viewers[0].out)?;
                let e = world.get_mut(37).unwrap();
                e.position[0] += 0.25;
                e.velocity = [0.0; 3];
                if landed {
                    e.dirty_data.push(DataEntry {
                        index: 10,
                        serializer: serializer::BOOLEAN,
                        value: Value::Bool(true),
                    });
                }
                level.tick(&present, &mut world, &mut viewers, None, |_, _| Some(kind));
                dump(&mut out, index, "change", viewers[0].out)?;
                level.tick(&present, &mut world, &mut viewers, None, |_, _| Some(kind));
                dump(&mut out, index, "again", viewers[0].out)?;
                index += 1;
            }
        }
    }
    Ok(())
}
