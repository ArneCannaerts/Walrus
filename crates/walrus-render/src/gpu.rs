//! Device creation.

use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum GpuError {
    #[error("no compatible GPU adapter: {0}")]
    NoAdapter(#[from] wgpu::RequestAdapterError),
    #[error("could not create the GPU device: {0}")]
    Device(#[from] wgpu::RequestDeviceError),
    #[error("could not create a surface: {0}")]
    Surface(#[from] wgpu::CreateSurfaceError),
    #[error("surface is not supported by the adapter")]
    SurfaceUnsupported,
}

/// The shared GPU device. One per process; every output and every texture uses it.
#[derive(Clone, Debug)]
pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub info: Arc<wgpu::AdapterInfo>,
}

impl Gpu {
    /// Creates the device on the DX12 backend (Windows) with the old FXC shader
    /// compiler, which ships with Windows and needs no extra DLL.
    pub fn new() -> Result<Self, GpuError> {
        Self::create(false)
    }

    /// Creates the device on the software rasterizer (WARP on Windows). Its
    /// output is the same on every machine, which golden-image tests need.
    pub fn new_software() -> Result<Self, GpuError> {
        Self::create(true)
    }

    fn create(software: bool) -> Result<Self, GpuError> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = if cfg!(windows) { wgpu::Backends::DX12 } else { wgpu::Backends::PRIMARY };
        desc.flags = if cfg!(debug_assertions) { wgpu::InstanceFlags::debugging() } else { wgpu::InstanceFlags::empty() };
        desc.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
        desc.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromHwnd;
        // WGPU_* environment variables override the above, for diagnosis.
        desc.backend_options = desc.backend_options.with_env();
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: software,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))?;
        let info = adapter.get_info();
        tracing::info!("GPU: {} ({:?}, driver {})", info.name, info.backend, info.driver_info);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("walrus"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))?;
        device.on_uncaptured_error(Arc::new(|e| tracing::error!("wgpu: {e}")));
        Ok(Self { instance, adapter, device, queue, info: Arc::new(info) })
    }
}
