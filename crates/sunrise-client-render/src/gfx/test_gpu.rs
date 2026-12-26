//! The renderer GPU tests' instances and adapters, with the shared GPU skip policy.

use std::sync::{Mutex, MutexGuard};

pub use sunrise_render_shaderpack::test_gpu::skip_or_fail;

static GPU_TEST: Mutex<()> = Mutex::new(());

/// Serialize an entire GPU test, including driver initialization and teardown.
///
/// Bind this guard before creating any GPU objects, in the test itself rather
/// than a helper returning those objects. Locals then drop before the guard,
/// including during unwinding; one guard also covers tests opening several devices.
pub fn lock() -> MutexGuard<'static, ()> {
    GPU_TEST.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(test)]
/// Default setup for tests that skip when either the adapter or device is unavailable.
/// The caller must hold [`lock`] until every returned object and GPU resource drops.
pub(crate) fn optional_device() -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    let adapter = adapter()?;
    let (device, queue) = optional_device_with(&adapter, &Default::default())?;
    Some((adapter, device, queue))
}

#[cfg(test)]
/// Find an adapter, reporting an unavailable adapter without hiding other failures.
pub(crate) fn adapter() -> Option<wgpu::Adapter> {
    request_adapter(&instance(), &Default::default())
}

#[cfg(test)]
/// Use the same missing adapter policy for tests that need a custom instance or request.
pub(crate) fn request_adapter(
    instance: &wgpu::Instance,
    options: &wgpu::RequestAdapterOptions<'_, '_>,
) -> Option<wgpu::Adapter> {
    match pollster::block_on(instance.request_adapter(options)) {
        Ok(adapter) => Some(adapter),
        Err(error @ wgpu::RequestAdapterError::NotFound { .. }) => {
            missing_adapter(error);
            None
        }
        Err(error) => panic!("GPU test adapter request failed: {error}"),
    }
}

#[cfg(test)]
pub(crate) fn missing_adapter(reason: impl std::fmt::Display) {
    skip_or_fail(format_args!("no GPU adapter: {reason}"));
}

#[cfg(test)]
/// Device creation may skip locally, but must succeed under the CI switch.
pub(crate) fn optional_device_with(
    adapter: &wgpu::Adapter,
    descriptor: &wgpu::DeviceDescriptor<'_>,
) -> Option<(wgpu::Device, wgpu::Queue)> {
    match pollster::block_on(adapter.request_device(descriptor)) {
        Ok(pair) => Some(pair),
        Err(error) => {
            skip_or_fail(format_args!("GPU test device creation failed: {error}"));
            None
        }
    }
}

#[cfg(test)]
/// A device with Improved Transparency (`oit::features`), or none (said on stderr).
pub(crate) fn oit_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let adapter = adapter()?;
    let features = crate::gfx::oit::features(&adapter);
    if !features.contains(wgpu::Features::FLOAT32_BLENDABLE) {
        skip_or_fail(format_args!(
            "Improved Transparency needs FLOAT32_BLENDABLE and blendable Rgba32Float on {:?}",
            adapter.get_info()
        ));
        return None;
    }
    eprintln!("adapter {:?}", adapter.get_info());
    optional_device_with(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_features: features,
            ..Default::default()
        },
    )
}

#[cfg(test)]
/// Check format usages before constructing a pipeline that needs them.
pub(crate) fn supports_texture_usage(
    adapter: &wgpu::Adapter,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> bool {
    if adapter
        .get_texture_format_features(format)
        .allowed_usages
        .contains(usage)
    {
        return true;
    }
    let info = adapter.get_info();
    skip_or_fail(format_args!(
        "{} / {:?} lacks {format:?} {usage:?}",
        info.name, info.backend
    ));
    false
}

#[cfg(test)]
/// Naga's GLSL writer cannot lower depth textureLoad (no downlevel flag describes it).
pub(crate) fn supports_depth_load(adapter: &wgpu::Adapter) -> bool {
    let info = adapter.get_info();
    if info.backend != wgpu::Backend::Gl {
        return true;
    }
    eprintln!(
        "skipped: {} / {:?} lacks depth textureLoad in GLSL",
        info.name, info.backend
    );
    false
}

#[cfg(test)]
/// Once capabilities are checked, device errors must fail rather than skip.
pub(crate) fn device(adapter: &wgpu::Adapter) -> (wgpu::Device, wgpu::Queue) {
    pollster::block_on(adapter.request_device(&Default::default()))
        .expect("GPU test device creation failed")
}

#[cfg(test)]
/// A new instance for one GPU test. On Windows it opens Vulkan and DirectX 12,
/// not OpenGL: WGL instances made and dropped from many test threads at once
/// deadlocked NVIDIA's driver, and the render tests hung most runs (#5238).
/// The game runs there on Vulkan or DirectX 12 unless neither works.
/// `WGPU_BACKEND` and the other `WGPU_*` variables still apply, as in the game.
pub(crate) fn instance() -> wgpu::Instance {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    if cfg!(windows) {
        descriptor.backends = wgpu::Backends::PRIMARY;
    }
    wgpu::Instance::new(descriptor.with_env())
}

/// The adapters players' shaders compile for, those this machine has: Vulkan,
/// and DirectX 12 with each of its compilers, with names for the tests' output.
/// Players' DirectX 12 compiles with FXC, part of Windows, and with DXC
/// (`dxcompiler.dll`, beside the game in the Windows x64 zip) on integrated
/// GPUs (`gfx/dx12_compiler.rs`); the two compile some shaders differently.
#[cfg(test)]
pub(crate) fn each_adapter() -> impl Iterator<Item = (wgpu::Adapter, &'static str)> {
    let mut adapters = [
        (wgpu::Backends::VULKAN, Default::default(), "Vulkan"),
        (
            wgpu::Backends::DX12,
            wgpu::Dx12Compiler::Fxc,
            "DirectX 12, FXC",
        ),
        (
            wgpu::Backends::DX12,
            wgpu::Dx12Compiler::default_dynamic_dxc(),
            "DirectX 12, DXC",
        ),
    ]
    .into_iter()
    .filter_map(|(backends, compiler, name)| {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = backends;
        desc.backend_options.dx12.shader_compiler = compiler;
        // Optimized as in a release build: wgpu's `DEBUG`, on in debug builds,
        // compiles DirectX 12 shaders without optimization, and hid FXC's
        // dropped test of #16168.
        desc.flags.remove(wgpu::InstanceFlags::DEBUG);
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        Some((adapter, name))
    })
    .peekable();
    if adapters.peek().is_none() {
        missing_adapter("neither Vulkan nor DirectX 12 found a device");
    }
    adapters
}
