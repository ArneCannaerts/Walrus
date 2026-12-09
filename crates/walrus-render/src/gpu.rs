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
    #[error("could not set up presentation: {0}")]
    Present(String),
}

/// Identifies a GPU adapter (its LUID) until the next restart of Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AdapterId(pub u64);

/// The shared GPU device. One per process; every output and every texture uses it.
#[derive(Clone, Debug)]
pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub info: Arc<wgpu::AdapterInfo>,
    /// The adapter the device runs on (`None` off Windows).
    pub adapter_id: Option<AdapterId>,
    /// The Direct3D 11 device output windows present through, created with
    /// the first output (offscreen use never needs it).
    #[cfg(windows)]
    presenter: Arc<std::sync::OnceLock<Arc<crate::surface::Presenter>>>,
}

impl Gpu {
    /// Creates the device on the DX12 backend (Windows) with the old FXC shader
    /// compiler, which ships with Windows and needs no extra DLL.
    ///
    /// The device runs on the adapter that drives the most monitors (see
    /// [`display_adapter`]): drawing on another one, such as a laptop's
    /// discrete GPU while the integrated one drives the screen, would copy
    /// every frame across and keep both GPUs awake.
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
        let wanted = if software { None } else { display_adapter() };
        let mut adapter = None;
        if let Some(id) = wanted {
            let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::DX12));
            adapter = adapters.into_iter().find(|a| adapter_id(a) == Some(id));
            if adapter.is_none() {
                tracing::warn!("the GPU driving the monitors is not usable with Direct3D 12; using the default one");
            }
        }
        let adapter = match adapter {
            Some(a) => a,
            None => pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: software,
                compatible_surface: None,
                apply_limit_buckets: false,
            }))?,
        };
        let info = adapter.get_info();
        tracing::info!("GPU: {} ({:?}, driver {})", info.name, info.backend, info.driver_info);
        // NV12 lets video frames stay in the decoder's format until we convert them.
        let features = adapter.features() & wgpu::Features::TEXTURE_FORMAT_NV12;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("walrus"),
            required_features: features,
            required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))?;
        device.on_uncaptured_error(Arc::new(|e| tracing::error!("wgpu: {e}")));
        let adapter_id = adapter_id(&adapter);
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            info: Arc::new(info),
            adapter_id,
            #[cfg(windows)]
            presenter: Default::default(),
        })
    }

    /// The presenter, created on first use.
    #[cfg(windows)]
    pub(crate) fn presenter(&self) -> Result<Arc<crate::surface::Presenter>, GpuError> {
        if let Some(p) = self.presenter.get() {
            return Ok(p.clone());
        }
        let p = Arc::new(crate::surface::Presenter::new(self)?);
        Ok(self.presenter.get_or_init(|| p).clone())
    }

    /// Whether presenting lost its device, so the whole renderer (this GPU
    /// included) must be rebuilt.
    pub fn presentation_lost(&self) -> bool {
        #[cfg(windows)]
        return self.presenter.get().is_some_and(|p| p.is_lost());
        #[cfg(not(windows))]
        false
    }
}

#[cfg(windows)]
fn adapter_id(adapter: &wgpu::Adapter) -> Option<AdapterId> {
    // SAFETY: reads the description of the DXGI adapter behind a live wgpu adapter.
    unsafe {
        let hal = adapter.as_hal::<wgpu::hal::api::Dx12>()?;
        let desc = hal.raw_adapter().GetDesc1().ok()?;
        Some(luid_id(desc.AdapterLuid))
    }
}

#[cfg(not(windows))]
fn adapter_id(_adapter: &wgpu::Adapter) -> Option<AdapterId> {
    None
}

#[cfg(windows)]
fn luid_id(luid: windows::Win32::Foundation::LUID) -> AdapterId {
    AdapterId(((luid.HighPart as u32 as u64) << 32) | luid.LowPart as u64)
}

/// What [`pick_display_adapter`] knows about one adapter.
#[derive(Clone, Copy, Debug)]
pub struct AdapterOutputs {
    pub id: AdapterId,
    /// Monitors on the desktop that this adapter drives.
    pub monitors: usize,
    /// Whether one of them is the primary monitor.
    pub primary: bool,
}

/// The adapter driving the most monitors; on a tie the one driving the
/// primary monitor, then the first listed. `None` if none drives any.
pub fn pick_display_adapter(adapters: &[AdapterOutputs]) -> Option<AdapterId> {
    adapters
        .iter()
        .enumerate()
        .filter(|(_, a)| a.monitors > 0)
        .max_by_key(|(i, a)| (a.monitors, a.primary, std::cmp::Reverse(*i)))
        .map(|(_, a)| a.id)
}

/// The adapter that drives the most desktop monitors right now. `None` if
/// DXGI cannot tell (then the high-performance adapter is used).
#[cfg(windows)]
pub fn display_adapter() -> Option<AdapterId> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
    // SAFETY: DXGI enumeration with locals as out-params.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut adapters = Vec::new();
        for i in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(i) else { break };
            let Ok(desc) = adapter.GetDesc1() else { continue };
            let mut entry = AdapterOutputs { id: luid_id(desc.AdapterLuid), monitors: 0, primary: false };
            for j in 0.. {
                let Ok(output) = adapter.EnumOutputs(j) else { break };
                let Ok(out) = output.GetDesc() else { continue };
                if !out.AttachedToDesktop.as_bool() {
                    continue;
                }
                entry.monitors += 1;
                let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                if GetMonitorInfoW(out.Monitor, &mut info).as_bool() && info.dwFlags & MONITORINFOF_PRIMARY != 0 {
                    entry.primary = true;
                }
            }
            adapters.push(entry);
        }
        pick_display_adapter(&adapters)
    }
}

#[cfg(not(windows))]
pub fn display_adapter() -> Option<AdapterId> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(id: u64, monitors: usize, primary: bool) -> AdapterOutputs {
        AdapterOutputs { id: AdapterId(id), monitors, primary }
    }

    #[test]
    fn display_adapter_drives_the_most_monitors() {
        assert_eq!(pick_display_adapter(&[a(1, 1, true), a(2, 2, false)]), Some(AdapterId(2)));
        // Laptop: the integrated GPU drives the screen, the discrete one nothing.
        assert_eq!(pick_display_adapter(&[a(1, 0, false), a(2, 1, true)]), Some(AdapterId(2)));
        // A tie goes to the primary monitor's adapter, then to the first.
        assert_eq!(pick_display_adapter(&[a(1, 1, false), a(2, 1, true)]), Some(AdapterId(2)));
        assert_eq!(pick_display_adapter(&[a(1, 1, false), a(2, 1, false)]), Some(AdapterId(1)));
        assert_eq!(pick_display_adapter(&[a(1, 0, false)]), None);
    }
}
