//! OpenHarmony WebGPU / GLES driver configuration helpers.

use std::sync::Arc;

/// Apply OpenHarmony WebGPU instance defaults: indirect-call validation masking, GLES fallback,
/// and disabling GL debug functions (Maleoon stack corruption / log spam guard) independently
/// of `WGPU_BACKEND`.
pub fn configure_gl_instance(setup: &mut eframe::egui_wgpu::WgpuSetupCreateNew) {
    setup.instance_descriptor.flags =
        setup.instance_descriptor.flags.difference(eframe::wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL).with_env();
    if std::env::var_os("WGPU_BACKEND").is_none() {
        setup.instance_descriptor.backends = eframe::wgpu::Backends::GL;
    }
    // Huawei Maleoon GLES drivers can corrupt their stack in glPopDebugGroup, and debug
    // callbacks add synchronous logging overhead on every frame.
    if std::env::var_os("WGPU_GL_DEBUG_FNS").is_none() {
        setup.instance_descriptor.backend_options.gl.debug_fns = eframe::wgpu::GlDebugFns::Disabled;
    }
}

/// Apply [`configure_gl_instance`] and align adapter `required_limits` with GLES device limits.
pub fn configure_wgpu_setup(setup: &mut eframe::egui_wgpu::WgpuSetupCreateNew) {
    configure_gl_instance(setup);
    let device_descriptor = Arc::clone(&setup.device_descriptor);
    setup.device_descriptor = Arc::new(move |adapter| {
        let mut descriptor = device_descriptor(adapter);
        let supported = adapter.limits();
        descriptor.required_limits = descriptor.required_limits.or_worse_values_from(&supported);
        descriptor.required_limits.max_texture_dimension_2d = supported.max_texture_dimension_2d;
        descriptor
    });
}

/// Convenience wrapper over `options.wgpu_options.wgpu_setup` for standard ability hosts.
pub fn configure_native_options(options: &mut eframe::NativeOptions) {
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        configure_wgpu_setup(setup);
    }
}
