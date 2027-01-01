//! The normal `ModelNormals` gives a polygon after an optional root scale and a chain of parts'
//! turns and scales, as `draw_model_part` and the entity draw step it (#6414), against
//! `ModelPart.translateAndRotate` and `PoseStack.Pose.transformNormal`.
use std::{fmt::Write, fs};
use sunrise_client::mobs::ModelNormals;

fn floats(text: &str) -> Vec<f32> {
    text.split_whitespace()
        .map(|v| v.parse().unwrap())
        .collect()
}

pub fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = crate::args().collect();
    let mut output = String::new();
    for (case, line) in fs::read_to_string(&args[1])?.lines().enumerate() {
        let (stack, normal) = line.split_once('|').expect("a normal");
        let mut stack = stack.split(';');
        let mut normals = ModelNormals::from_rotation(glam::Mat4::IDENTITY);
        let root = stack.next().unwrap().trim();
        if root != "-" {
            let s = floats(root);
            normals.scale(glam::Vec3::new(s[0], s[1], s[2]));
        }
        for part in stack {
            let p = floats(part);
            normals = normals.part([0.0, 0.0, 0.0, p[0], p[1], p[2], p[3], p[4], p[5]]);
        }
        let n = floats(normal);
        let v = normals.turn([n[0], n[1], n[2]]);
        writeln!(
            output,
            "{case} {:x} {:x} {:x}",
            v.x.to_bits(),
            v.y.to_bits(),
            v.z.to_bits()
        )?;
    }
    fs::write(&args[2], output)?;
    Ok(())
}
