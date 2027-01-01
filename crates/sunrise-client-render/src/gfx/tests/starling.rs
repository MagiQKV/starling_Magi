//! Starling's part of tests.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;
// The device's Starling checks live in gfx/device/starling.rs since the move out of Sunrise's files.
use crate::gfx::device::{compute_blackens_sprites, renders_depth, rogue_vulkan_crashes};

/// PowerVR's old OpenGL ES drivers take the solid terrain's vertices as attributes, not from
/// storage (#1382); the newer ones, PowerVR's Vulkan and the other GPUs keep their flat draws.
#[test]
fn old_powervr_opengl_reads_no_vertices_from_storage() {
    use wgpu::Backend::{Gl, Vulkan};
    let old = |name: &str, backend, driver_info: &str| {
        crate::gfx::flat::is_old_powervr_gl(&wgpu::AdapterInfo {
            name: name.into(),
            vendor: 0x1010,
            device: 0,
            device_type: wgpu::DeviceType::Other,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: driver_info.into(),
            backend,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        })
    };
    let ge8320 = "PowerVR Rogue GE8320";
    assert!(old(ge8320, Gl, "OpenGL ES 3.2 build 1.9@4971894"));
    assert!(old(ge8320, Gl, "OpenGL ES 3.2 build 1.10@5130912"));
    assert!(old("PowerVR Rogue GE8300", Gl, ""));
    assert!(!old(ge8320, Gl, "OpenGL ES 3.2 build 1.13@5776728"));
    assert!(!old(ge8320, Gl, "OpenGL ES 3.2 build 24.2@6643903"));
    assert!(!old(ge8320, Vulkan, "1.10@5130912"));
    assert!(!old("Adreno (TM) 610", Gl, "OpenGL ES 3.2 V@0502.0"));
}

/// PowerVR's OpenGL ES animates its block sprites on the CPU.
#[test]
fn powervr_opengl_animates_its_sprites_on_the_cpu() {
    use wgpu::Backend;
    assert!(compute_blackens_sprites(
        Backend::Gl,
        "PowerVR Rogue GE8320"
    ));
    assert!(compute_blackens_sprites(
        Backend::Gl,
        "PowerVR Rogue GE8300"
    ));
    assert!(!compute_blackens_sprites(
        Backend::Vulkan,
        "PowerVR BXM-8-256"
    ));
    assert!(!compute_blackens_sprites(Backend::Gl, "Mali-G57 MC2"));
    assert!(!compute_blackens_sprites(Backend::Gl, "Adreno (TM) 610"));
}

#[test]
pub(super) fn a_clamped_shadow_view_keeps_what_lies_toward_the_light() {
    use glam::{Mat4, Vec3};
    // The shadow camera with the sun overhead: 128 blocks up, 256 deep (wgpu depth).
    let view = Mat4::look_to_rh(Vec3::new(0.0, 128.0, 0.0), Vec3::NEG_Y, Vec3::Z);
    let cull = Mat4::orthographic_rh(-64.0, 64.0, -64.0, 64.0, 0.05, 256.0) * view;
    let above = (Vec3::new(-8.0, 200.0, -8.0), Vec3::new(8.0, 216.0, 8.0));
    assert!(!super::super::light_frustum(cull, false).intersects(above.0, above.1));
    assert!(super::super::light_frustum(cull, true).intersects(above.0, above.1));
    // Still bounded across the light's rays.
    let beside = (Vec3::new(100.0, 0.0, 0.0), Vec3::new(116.0, 16.0, 16.0));
    assert!(!super::super::light_frustum(cull, true).intersects(beside.0, beside.1));
}

/// Adreno 506's Vulkan can't draw into Depth32Float (#395): such an adapter is skipped, so
/// the next backend (OpenGL ES) opens instead of a pipeline failing at startup.
#[test]
pub(super) fn an_adapter_that_cannot_draw_into_depth32float_is_skipped() {
    use wgpu::{TextureFormatFeatureFlags, TextureFormatFeatures, TextureUsages};
    let features = |allowed_usages| TextureFormatFeatures {
        allowed_usages,
        flags: TextureFormatFeatureFlags::empty(),
    };
    assert!(renders_depth(features(
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING
    )));
    assert!(!renders_depth(features(
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_SRC
    )));
}

/// PowerVR Rogue starts on OpenGL ES with Auto; the B-Series keeps Vulkan (#381).
#[test]
pub(super) fn auto_leaves_vulkan_on_powervr_rogue_only() {
    assert!(rogue_vulkan_crashes("PowerVR Rogue GE8320"));
    assert!(rogue_vulkan_crashes("PowerVR Rogue GE8322"));
    assert!(
        !rogue_vulkan_crashes("PowerVR BXM-8-256"),
        "the B-Series keeps Vulkan"
    );
    assert!(!rogue_vulkan_crashes("Mali-G57 MC2"));
    assert!(!rogue_vulkan_crashes("Adreno (TM) 610"));
}
