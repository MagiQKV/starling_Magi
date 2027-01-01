//! Starling's part of flat.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

/// PowerVR Rogue's Vulkan driver (the GE8320's 1.13) draws terrain in pieces with per-section
/// draws, without an error: flat frames need neither `first_instance` nor a vertex offset.
pub fn is_powervr_vulkan(info: &wgpu::AdapterInfo) -> bool {
    info.backend == wgpu::Backend::Vulkan
        && (info.vendor == 0x1010 || info.name.contains("PowerVR"))
}

/// PowerVR's OpenGL ES before driver 1.13 (GE8320 drivers 1.9 and 1.10, Android 8 and 9): the solid terrain turned black from
/// one frame to the next, a second or so into the first world, and stayed black in the worlds
/// after, while the water and the glass in the same frame kept their colours (#1382, #1230, #911).
/// With flat draws the solid terrain reads its vertices in the shader from the arena's storage
/// buffer (`vs_section`); the translucent terrain takes them as vertex attributes. Without flat
/// draws the solid terrain takes them so too, as on every GPU without vertex storage buffers.
/// The GE8320's driver 1.13 draws the same build's terrain right (#1459's screenshot). A driver
/// that doesn't say its version counts as an old one.
pub fn is_old_powervr_gl(info: &wgpu::AdapterInfo) -> bool {
    info.backend == wgpu::Backend::Gl
        && info.name.contains("PowerVR")
        && powervr_driver(&info.driver_info).is_none_or(|version| version < (1, 13))
}

/// The driver's version in PowerVR's `GL_VERSION`, "OpenGL ES 3.2 build 1.10@5130912".
fn powervr_driver(version: &str) -> Option<(u32, u32)> {
    let (_, build) = version.split_once("build ")?;
    let (major, minor) = build.split('@').next()?.split_once('.')?;
    Some((major.trim().parse().ok()?, minor.trim().parse().ok()?))
}

/// `is_powervr_vulkan`'s flat frames on Adreno's Vulkan, for frames without a shader pack. Vasysik's Android fork measured
/// an Adreno 710 at 2560x1600 and 16 chunks: 46.05 ms of GPU time (20.09 FPS) with per-section
/// indirect draws, 22.30 ms (38.37 FPS) drawn flat.
pub(super) const ADRENO_MIN_SECTIONS: usize = 512;

/// Where `for_vanilla` holds: sections in view from which a frame is drawn flat.
pub fn vanilla_min_sections(info: &wgpu::AdapterInfo) -> usize {
    if super::super::adreno::adreno_vulkan(info) {
        ADRENO_MIN_SECTIONS
    } else {
        MIN_SECTIONS
    }
}
