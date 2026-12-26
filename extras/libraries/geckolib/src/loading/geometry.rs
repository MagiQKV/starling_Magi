//! Bedrock Geometry JSON (`1.12.0` / `1.14.0` / `1.21.0`) loader and baker to [`BakedGeoModel`],
//! faithfully matching GeckoLib 26.3's `GeometryDefinition`, `GeometryBone`, `GeometryCube`,
//! `VertexSet`, and `GeometryQuadUvs`.

use crate::cache::model::{
    BakedGeoModel, FaceDirection, GeoBone, GeoCube, GeoLocator, GeoQuad, GeoVertex, ModelProperties,
};
use glam::Vec3;
use serde_json::Value;
use std::collections::HashMap;

/// Error returned when parsing a Bedrock `.geo.json` file fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeometryLoadError(pub String);

impl std::fmt::Display for GeometryLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GeometryLoadError {}

/// Parse and bake a Bedrock `.geo.json` document into a [`BakedGeoModel`].
///
/// Supports `format_version` `1.12.0`, `1.14.0`, and `1.21.0` (`minecraft:geometry` array).
pub fn parse_geometry_json(json: &str) -> Result<BakedGeoModel, GeometryLoadError> {
    let root: Value =
        serde_json::from_str(json).map_err(|e| GeometryLoadError(format!("invalid JSON: {e}")))?;
    let geometries = root
        .get("minecraft:geometry")
        .and_then(Value::as_array)
        .ok_or_else(|| GeometryLoadError("missing 'minecraft:geometry' array".into()))?;
    let first = geometries
        .first()
        .ok_or_else(|| GeometryLoadError("empty 'minecraft:geometry' array".into()))?;
    bake_geometry_definition(first)
}

fn bake_geometry_definition(def: &Value) -> Result<BakedGeoModel, GeometryLoadError> {
    let props = parse_description(def.get("description"));
    let raw_bones = def
        .get("bones")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut parsed_bones = Vec::with_capacity(raw_bones.len());
    for raw in raw_bones {
        parsed_bones.push(parse_bone(raw)?);
    }

    let mut name_to_idx: HashMap<&str, usize> = HashMap::with_capacity(parsed_bones.len());
    for (idx, bone) in parsed_bones.iter().enumerate() {
        name_to_idx.insert(bone.name.as_str(), idx);
    }

    let mut children_indices: Vec<Vec<usize>> = vec![Vec::new(); parsed_bones.len()];
    let mut top_indices = Vec::new();
    for (idx, bone) in parsed_bones.iter().enumerate() {
        if let Some(parent_name) = &bone.parent {
            let Some(&parent_idx) = name_to_idx.get(parent_name.as_str()) else {
                return Err(GeometryLoadError(format!(
                    "bone '{}' references missing parent '{}'",
                    bone.name, parent_name
                )));
            };
            children_indices[parent_idx].push(idx);
        } else {
            top_indices.push(idx);
        }
    }

    // Iterative BFS topological order from roots: detects cycles and gives a stack-safe
    // bottom-up baking order (reversing `order` guarantees children are baked before parents).
    let mut order = Vec::with_capacity(parsed_bones.len());
    let mut queue = std::collections::VecDeque::from_iter(top_indices.iter().copied());
    while let Some(idx) = queue.pop_front() {
        order.push(idx);
        for &child in &children_indices[idx] {
            queue.push_back(child);
        }
    }
    if order.len() != parsed_bones.len() {
        return Err(GeometryLoadError(
            "bone hierarchy contains a parent cycle".into(),
        ));
    }

    let mut all_locators = HashMap::new();
    let mut bones = Vec::with_capacity(parsed_bones.len());
    let mut bone_indices = HashMap::with_capacity(parsed_bones.len());
    for (idx, raw) in parsed_bones.iter().enumerate() {
        bone_indices.insert(raw.name.clone(), idx);
        bones.push(bake_single_bone(
            raw,
            std::mem::take(&mut children_indices[idx]),
            &props,
            &mut all_locators,
        ));
    }

    Ok(BakedGeoModel {
        bones,
        top_level_bones: top_indices,
        bone_indices: std::sync::Arc::new(bone_indices),
        locators: all_locators,
        properties: props,
    })
}

fn parse_description(desc: Option<&Value>) -> ModelProperties {
    let Some(obj) = desc.and_then(Value::as_object) else {
        return ModelProperties::default();
    };
    let read_dim = |key: &str| -> u32 {
        obj.get(key)
            .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)))
            .unwrap_or(16) as u32
    };
    ModelProperties {
        identifier: obj
            .get("identifier")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("geometry.unknown")
            .to_owned(),
        texture_width: read_dim("texture_width"),
        texture_height: read_dim("texture_height"),
        visible_bounds_width: obj
            .get("visible_bounds_width")
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as f32,
        visible_bounds_height: obj
            .get("visible_bounds_height")
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as f32,
        visible_bounds_offset: parse_vec3(obj.get("visible_bounds_offset")).unwrap_or(Vec3::ZERO),
    }
}

struct RawBone {
    name: String,
    parent: Option<String>,
    pivot: Vec3,
    rotation: Vec3,
    mirror: Option<bool>,
    inflate: Option<f32>,
    cubes: Vec<RawCube>,
    locators: HashMap<String, RawLocator>,
}

struct RawLocator {
    offset: Vec3,
    rotation: Vec3,
}

struct RawCube {
    origin: Vec3,
    size: Vec3,
    rotation: Vec3,
    pivot: Vec3,
    inflate: Option<f32>,
    mirror: Option<bool>,
    uv: RawUv,
}

enum RawUv {
    Box(f64, f64),
    PerFace(HashMap<FaceDirection, RawFaceUv>),
}

struct RawFaceUv {
    uv: (f64, f64),
    uv_size: (f64, f64),
    uv_rotation: UvFaceRotation,
}

#[derive(Clone, Copy)]
enum UvFaceRotation {
    None,
    Cw90,
    Cw180,
    Cw270,
}

impl UvFaceRotation {
    fn from_degrees(deg: i32) -> Self {
        let normalized = deg.rem_euclid(360);
        match (normalized / 90) % 4 {
            0 => Self::None,
            1 => Self::Cw90,
            2 => Self::Cw180,
            _ => Self::Cw270,
        }
    }

    fn rotated_uvs(self, u: f64, v: f64, u_width: f64, v_height: f64) -> [(f32, f32); 4] {
        let arr = match self {
            Self::None => [(u, v), (u_width, v), (u_width, v_height), (u, v_height)],
            Self::Cw90 => [(u_width, v), (u_width, v_height), (u, v_height), (u, v)],
            Self::Cw180 => [(u_width, v_height), (u, v_height), (u, v), (u_width, v)],
            Self::Cw270 => [(u, v_height), (u, v), (u_width, v), (u_width, v_height)],
        };
        arr.map(|(a, b)| (a as f32, b as f32))
    }
}

fn parse_bone(val: &Value) -> Result<RawBone, GeometryLoadError> {
    let obj = val
        .as_object()
        .ok_or_else(|| GeometryLoadError("bone entry is not a JSON object".into()))?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| GeometryLoadError("bone missing 'name'".into()))?
        .to_owned();
    let parent = obj
        .get("parent")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let pivot = parse_vec3(obj.get("pivot")).unwrap_or(Vec3::ZERO);
    let rotation = parse_vec3(obj.get("rotation")).unwrap_or(Vec3::ZERO);
    let mirror = obj.get("mirror").and_then(Value::as_bool);
    let inflate = obj.get("inflate").and_then(Value::as_f64).map(|v| v as f32);

    let mut cubes = Vec::new();
    if let Some(arr) = obj.get("cubes").and_then(Value::as_array) {
        for cube_val in arr {
            cubes.push(parse_cube(cube_val)?);
        }
    }

    let mut locators = HashMap::new();
    if let Some(loc_obj) = obj.get("locators").and_then(Value::as_object) {
        for (loc_name, loc_val) in loc_obj {
            let (offset, rot) = if let Some(arr) = loc_val.as_array() {
                (parse_vec3_array(arr), Vec3::ZERO)
            } else if let Some(o) = loc_val.as_object() {
                (
                    parse_vec3(o.get("offset")).unwrap_or(Vec3::ZERO),
                    parse_vec3(o.get("rotation")).unwrap_or(Vec3::ZERO),
                )
            } else {
                (Vec3::ZERO, Vec3::ZERO)
            };
            locators.insert(
                loc_name.clone(),
                RawLocator {
                    offset,
                    rotation: rot,
                },
            );
        }
    }

    Ok(RawBone {
        name,
        parent,
        pivot,
        rotation,
        mirror,
        inflate,
        cubes,
        locators,
    })
}

fn parse_cube(val: &Value) -> Result<RawCube, GeometryLoadError> {
    let obj = val
        .as_object()
        .ok_or_else(|| GeometryLoadError("cube entry is not a JSON object".into()))?;
    let origin = parse_vec3(obj.get("origin")).unwrap_or(Vec3::ZERO);
    let size = parse_vec3(obj.get("size")).unwrap_or(Vec3::ZERO);
    let rotation = parse_vec3(obj.get("rotation")).unwrap_or(Vec3::ZERO);
    let pivot = parse_vec3(obj.get("pivot")).unwrap_or(Vec3::ZERO);
    let inflate = obj.get("inflate").and_then(Value::as_f64).map(|v| v as f32);
    let mirror = obj.get("mirror").and_then(Value::as_bool);
    let uv = parse_uv(obj.get("uv"))?;

    Ok(RawCube {
        origin,
        size,
        rotation,
        pivot,
        inflate,
        mirror,
        uv,
    })
}

fn parse_uv(val: Option<&Value>) -> Result<RawUv, GeometryLoadError> {
    let Some(val) = val else {
        return Ok(RawUv::Box(0.0, 0.0));
    };
    if let Some(arr) = val.as_array() {
        let u = arr.first().and_then(Value::as_f64).unwrap_or(0.0);
        let v = arr.get(1).and_then(Value::as_f64).unwrap_or(0.0);
        return Ok(RawUv::Box(u, v));
    }
    if let Some(obj) = val.as_object() {
        let mut map = HashMap::new();
        for (face_name, face_val) in obj {
            let dir = FaceDirection::from_name(face_name).ok_or_else(|| {
                GeometryLoadError(format!("unknown UV face direction '{face_name}'"))
            })?;
            let face_obj = face_val.as_object().ok_or_else(|| {
                GeometryLoadError(format!("UV face '{face_name}' is not an object"))
            })?;
            let uv = parse_pair(face_obj.get("uv"));
            let uv_size = parse_pair(face_obj.get("uv_size"));
            let rot_deg = face_obj
                .get("uv_rotation")
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32;
            map.insert(
                dir,
                RawFaceUv {
                    uv,
                    uv_size,
                    uv_rotation: UvFaceRotation::from_degrees(rot_deg),
                },
            );
        }
        return Ok(RawUv::PerFace(map));
    }
    Err(GeometryLoadError("invalid 'uv' field on cube".into()))
}

fn bake_single_bone(
    raw: &RawBone,
    children: Vec<usize>,
    props: &ModelProperties,
    all_locators: &mut HashMap<String, GeoLocator>,
) -> GeoBone {
    let cubes: Vec<GeoCube> = raw.cubes.iter().map(|c| bake_cube(c, raw, props)).collect();
    let mut locators = Vec::with_capacity(raw.locators.len());
    for (name, loc) in &raw.locators {
        let baked = GeoLocator {
            name: name.clone(),
            offset: Vec3::new(-loc.offset.x, loc.offset.y, loc.offset.z),
            rotation: Vec3::new(
                (-loc.rotation.x).to_radians(),
                (-loc.rotation.y).to_radians(),
                loc.rotation.z.to_radians(),
            ),
        };
        all_locators.insert(name.clone(), baked.clone());
        locators.push(baked);
    }

    GeoBone {
        name: std::sync::Arc::from(raw.name.as_str()),
        pivot: Vec3::new(-raw.pivot.x, raw.pivot.y, raw.pivot.z),
        base_rotation: Vec3::new(
            (-raw.rotation.x).to_radians(),
            (-raw.rotation.y).to_radians(),
            raw.rotation.z.to_radians(),
        ),
        cubes,
        locators,
        children,
    }
}

fn bake_cube(raw: &RawCube, bone: &RawBone, props: &ModelProperties) -> GeoCube {
    let mirror = raw.mirror.unwrap_or(bone.mirror == Some(true));
    let inflate = raw.inflate.or(bone.inflate).unwrap_or(0.0) / 16.0;
    let model_scale = 1.0_f32 / 16.0;
    let size = raw.size;
    let origin = Vec3::new(
        -(raw.origin.x + size.x) * model_scale,
        raw.origin.y * model_scale,
        raw.origin.z * model_scale,
    );
    let rotation = Vec3::new(
        (-raw.rotation.x).to_radians(),
        (-raw.rotation.y).to_radians(),
        raw.rotation.z.to_radians(),
    );
    let pivot = Vec3::new(-raw.pivot.x, raw.pivot.y, raw.pivot.z);
    let vert_size = size * model_scale;
    let vertices = VertexSet::new(origin, vert_size, inflate);
    let tex_w = props.texture_width.max(1) as f64;
    let tex_h = props.texture_height.max(1) as f64;

    let dirs = [
        FaceDirection::West,
        FaceDirection::East,
        FaceDirection::North,
        FaceDirection::South,
        FaceDirection::Up,
        FaceDirection::Down,
    ];
    let quads = dirs.map(|dir| build_quad(&vertices, size, &raw.uv, dir, mirror, tex_w, tex_h));
    let has_rotation = rotation.x != 0.0 || rotation.y != 0.0 || rotation.z != 0.0;

    GeoCube {
        quads,
        pivot,
        rotation,
        size,
        has_rotation,
    }
}

fn is_zero_size_face(size: Vec3, dir: FaceDirection) -> bool {
    if size.x == 0.0 {
        return !matches!(dir, FaceDirection::West | FaceDirection::East);
    }
    if size.y == 0.0 {
        return !matches!(dir, FaceDirection::Up | FaceDirection::Down);
    }
    if size.z == 0.0 {
        return !matches!(dir, FaceDirection::North | FaceDirection::South);
    }
    false
}

fn build_quad(
    vertices: &VertexSet,
    cube_size: Vec3,
    uv: &RawUv,
    dir: FaceDirection,
    mirror: bool,
    tex_w: f64,
    tex_h: f64,
) -> Option<GeoQuad> {
    if is_zero_size_face(cube_size, dir) {
        return None;
    }

    match uv {
        RawUv::Box(u, v) => {
            let uv_size = Vec3::new(
                cube_size.x.floor(),
                cube_size.y.floor(),
                cube_size.z.floor(),
            );
            let (uv_coords, face_size) = box_uv_for_direction(dir, *u, *v, uv_size);
            Some(bake_quad(
                vertices,
                QuadBakeSpec {
                    uv_coords,
                    uv_size: face_size,
                    uv_rotation: UvFaceRotation::None,
                    is_box_uv: true,
                    tex_w,
                    tex_h,
                    mirror,
                    dir,
                },
            ))
        }
        RawUv::PerFace(map) => {
            let face = map.get(&dir)?;
            Some(bake_quad(
                vertices,
                QuadBakeSpec {
                    uv_coords: face.uv,
                    uv_size: face.uv_size,
                    uv_rotation: face.uv_rotation,
                    is_box_uv: false,
                    tex_w,
                    tex_h,
                    mirror,
                    dir,
                },
            ))
        }
    }
}

fn box_uv_for_direction(
    dir: FaceDirection,
    u: f64,
    v: f64,
    size: Vec3,
) -> ((f64, f64), (f64, f64)) {
    let (sx, sy, sz) = (size.x as f64, size.y as f64, size.z as f64);
    match dir {
        FaceDirection::West => ((u + sz + sx, v + sz), (sz, sy)),
        FaceDirection::East => ((u, v + sz), (sz, sy)),
        FaceDirection::North => ((u + sz, v + sz), (sx, sy)),
        FaceDirection::South => ((u + sz + sx + sz, v + sz), (sx, sy)),
        FaceDirection::Up => ((u + sz, v), (sx, sz)),
        FaceDirection::Down => ((u + sz + sx, v + sz), (sx, -sz)),
    }
}

struct QuadBakeSpec {
    uv_coords: (f64, f64),
    uv_size: (f64, f64),
    uv_rotation: UvFaceRotation,
    is_box_uv: bool,
    tex_w: f64,
    tex_h: f64,
    mirror: bool,
    dir: FaceDirection,
}

fn bake_quad(vertices: &VertexSet, spec: QuadBakeSpec) -> GeoQuad {
    let mut verts = vertices.vertices_for_quad(spec.dir, spec.is_box_uv, spec.mirror);
    let mut normal = spec.dir.normal();

    let mut u = spec.uv_coords.0 / spec.tex_w;
    let v = spec.uv_coords.1 / spec.tex_h;
    let mut u_width = (spec.uv_coords.0 + spec.uv_size.0) / spec.tex_w;
    let v_height = (spec.uv_coords.1 + spec.uv_size.1) / spec.tex_h;

    if !spec.mirror {
        std::mem::swap(&mut u, &mut u_width);
    } else {
        normal.x = -normal.x;
    }

    let uvs = spec.uv_rotation.rotated_uvs(u, v, u_width, v_height);
    for (vert, (tu, tv)) in verts.iter_mut().zip(uvs) {
        *vert = vert.with_uv(tu, tv);
    }

    GeoQuad {
        vertices: verts,
        normal,
        direction: spec.dir,
    }
}

struct VertexSet {
    bottom_left_back: GeoVertex,
    bottom_right_back: GeoVertex,
    top_left_back: GeoVertex,
    top_right_back: GeoVertex,
    top_left_front: GeoVertex,
    top_right_front: GeoVertex,
    bottom_left_front: GeoVertex,
    bottom_right_front: GeoVertex,
}

impl VertexSet {
    fn new(origin: Vec3, size: Vec3, inflate: f32) -> Self {
        let x0 = origin.x - inflate;
        let x1 = origin.x + size.x + inflate;
        let y0 = origin.y - inflate;
        let y1 = origin.y + size.y + inflate;
        let z0 = origin.z - inflate;
        let z1 = origin.z + size.z + inflate;
        Self {
            bottom_left_back: GeoVertex::new(x0, y0, z0),
            bottom_right_back: GeoVertex::new(x0, y0, z1),
            top_left_back: GeoVertex::new(x0, y1, z0),
            top_right_back: GeoVertex::new(x0, y1, z1),
            top_left_front: GeoVertex::new(x1, y1, z0),
            top_right_front: GeoVertex::new(x1, y1, z1),
            bottom_left_front: GeoVertex::new(x1, y0, z0),
            bottom_right_front: GeoVertex::new(x1, y0, z1),
        }
    }

    fn vertices_for_quad(&self, dir: FaceDirection, box_uv: bool, mirror: bool) -> [GeoVertex; 4] {
        let west = [
            self.top_right_back,
            self.top_left_back,
            self.bottom_left_back,
            self.bottom_right_back,
        ];
        let east = [
            self.top_left_front,
            self.top_right_front,
            self.bottom_right_front,
            self.bottom_left_front,
        ];
        let north = [
            self.top_left_back,
            self.top_left_front,
            self.bottom_left_front,
            self.bottom_left_back,
        ];
        let south = [
            self.top_right_front,
            self.top_right_back,
            self.bottom_right_back,
            self.bottom_right_front,
        ];
        let up = [
            self.top_right_back,
            self.top_right_front,
            self.top_left_front,
            self.top_left_back,
        ];
        let down = [
            self.bottom_left_back,
            self.bottom_left_front,
            self.bottom_right_front,
            self.bottom_right_back,
        ];
        match dir {
            FaceDirection::West => {
                if mirror {
                    east
                } else {
                    west
                }
            }
            FaceDirection::East => {
                if mirror {
                    west
                } else {
                    east
                }
            }
            FaceDirection::North => north,
            FaceDirection::South => south,
            FaceDirection::Up => {
                if mirror && !box_uv {
                    down
                } else {
                    up
                }
            }
            FaceDirection::Down => {
                if mirror && !box_uv {
                    up
                } else {
                    down
                }
            }
        }
    }
}

fn parse_vec3(val: Option<&Value>) -> Option<Vec3> {
    val.and_then(Value::as_array).map(|a| parse_vec3_array(a))
}

fn parse_vec3_array(arr: &[Value]) -> Vec3 {
    Vec3::new(
        arr.first().and_then(Value::as_f64).unwrap_or(0.0) as f32,
        arr.get(1).and_then(Value::as_f64).unwrap_or(0.0) as f32,
        arr.get(2).and_then(Value::as_f64).unwrap_or(0.0) as f32,
    )
}

fn parse_pair(val: Option<&Value>) -> (f64, f64) {
    let Some(arr) = val.and_then(Value::as_array) else {
        return (0.0, 0.0);
    };
    (
        arr.first().and_then(Value::as_f64).unwrap_or(0.0),
        arr.get(1).and_then(Value::as_f64).unwrap_or(0.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bedrock_1_12_geometry_with_hierarchy_and_box_uv() {
        let json = r#"{
            "format_version": "1.12.0",
            "minecraft:geometry": [{
                "description": {
                    "identifier": "geometry.example",
                    "texture_width": 64,
                    "texture_height": 64
                },
                "bones": [
                    {
                        "name": "root",
                        "pivot": [0, 12, 0],
                        "cubes": [
                            {"origin": [-4, 0, -4], "size": [8, 12, 8], "uv": [0, 0]}
                        ]
                    },
                    {
                        "name": "head",
                        "parent": "root",
                        "pivot": [0, 12, 0],
                        "rotation": [10, 20, 30],
                        "cubes": [
                            {"origin": [-3, 12, -3], "size": [6, 6, 6], "uv": [0, 20]}
                        ]
                    }
                ]
            }]
        }"#;
        let model = parse_geometry_json(json).unwrap();
        assert_eq!(model.properties.identifier, "geometry.example");
        assert_eq!(model.top_level_bones.len(), 1);
        let root = model.get_bone("root").unwrap();
        assert_eq!(root.children.len(), 1);
        let head = model.get_bone("head").unwrap();
        assert!((head.base_rotation.x - (-10.0_f32).to_radians()).abs() < 1e-6);
        assert!((head.base_rotation.y - (-20.0_f32).to_radians()).abs() < 1e-6);
        assert!((head.base_rotation.z - 30.0_f32.to_radians()).abs() < 1e-6);
        assert!(root.cubes[0].quads.iter().all(Option::is_some));
    }

    #[test]
    fn deep_100k_bone_chain_loads_clones_compares_and_drops_without_stack_overflow() {
        use std::fmt::Write;
        let n = 100_000usize;
        let mut json = String::with_capacity(n * 48);
        json.push_str(
            r#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.deep"},"bones":["#,
        );
        for i in 0..n {
            if i > 0 {
                json.push(',');
            }
            if i == 0 {
                let _ = write!(json, r#"{{"name":"b0","pivot":[0,0,0]}}"#);
            } else {
                let _ = write!(
                    json,
                    r#"{{"name":"b{i}","parent":"b{}","pivot":[0,0,0]}}"#,
                    i - 1
                );
            }
        }
        json.push_str("]}]}");

        let model = parse_geometry_json(&json).expect("100k bone chain must load");
        assert_eq!(model.bones.len(), n);
        assert_eq!(model.top_level_bones, vec![0]);
        assert!(model.get_bone("b99999").is_some());
        let cloned = model.clone();
        assert_eq!(model, cloned);
        let snaps = crate::animation::BoneSnapshots::from_model(&model);
        assert!(snaps.get("b99999").is_some());
        drop(cloned);
        drop(model);
    }
}
