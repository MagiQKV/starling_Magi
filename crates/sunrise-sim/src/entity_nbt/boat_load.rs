use super::projectile_fields::{PassthroughKeys, write_optional};
use super::{loaded_motion, position, rotation};
use crate::store::codec::{Decoded, FamilyCodec};
use sunrise_core::geometry::Vec3;
use sunrise_core::nbt::{Compound, Tag};

/// The boat keys beside the base: cargo, leash and wood type, each kept as saved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoatFields {
    pub items: Option<Tag>,
    pub leash: Option<Tag>,
    pub variant: Option<Tag>,
    pub passthrough: PassthroughKeys,
}

pub struct BoatCodec;

impl FamilyCodec<BoatFields> for BoatCodec {
    const OWNS: &'static [&'static str] = &["Items", "leash", "Type", "invulnerable_time", "Team"];

    fn write_fields(value: &BoatFields, out: &mut Compound) {
        write_optional(out, "Items", &value.items);
        write_optional(out, "leash", &value.leash);
        write_optional(out, "Type", &value.variant);
        value.passthrough.write(out);
    }

    fn read_fields(tag: &Compound) -> Decoded<BoatFields> {
        Decoded::Known(BoatFields {
            items: tag.get_str("Items").cloned(),
            leash: tag.get_str("leash").cloned(),
            variant: tag.get_str("Type").cloned(),
            passthrough: PassthroughKeys::read(tag),
        })
    }

    fn finalize(_value: &mut BoatFields) {}
}

/// `Entity.load` for a record with a saved position: clamp coordinates before
/// rebuilding the box. Reject invalid positions; motion over 10 resets.
pub fn boat_from_nbt(tag: &Tag) -> Option<(Vec3, Vec3, f32)> {
    let p = position(tag)?;
    let p = Vec3::new(
        p.x.clamp(-30_000_512.0, 30_000_512.0),
        p.y.clamp(-20_000_000.0, 20_000_000.0),
        p.z.clamp(-30_000_512.0, 30_000_512.0),
    );
    p.is_finite()
        .then(|| (p, loaded_motion(tag), rotation(tag)[0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_clamps_each_position_axis_and_only_motion_over_ten() {
        let doubles = |v: [f64; 3]| Tag::List(v.map(|v| Tag::Double(v.to_bits())).to_vec());
        for (raw, expected) in [
            (
                [40_000_000.0, 30_000_000.0, -40_000_000.0],
                [30_000_512.0, 20_000_000.0, -30_000_512.0],
            ),
            (
                [-40_000_000.0, -30_000_000.0, 40_000_000.0],
                [-30_000_512.0, -20_000_000.0, 30_000_512.0],
            ),
            ([1.25, -64.0, -3.5], [1.25, -64.0, -3.5]),
        ] {
            let tag = Tag::compound([
                ("Pos", doubles(raw)),
                ("Motion", doubles([10.0, -10.0, 10.00001])),
            ]);
            let (p, m, _) = boat_from_nbt(&tag).unwrap();
            assert_eq!(p.components(), expected);
            assert_eq!(m, Vec3::new(10.0, -10.0, 0.0));
        }
        let tag = Tag::compound([("Pos", doubles([0.0, f64::NAN, 0.0]))]);
        assert!(boat_from_nbt(&tag).is_none());
    }
}
