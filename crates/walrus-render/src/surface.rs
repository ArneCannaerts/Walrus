//! Output windows on Windows: wgpu (Direct3D 12) draws each frame into a
//! texture shared with a small Direct3D 11 device, which copies it into the
//! window's swapchain and presents it.
//!
//! Why not present from Direct3D 12: AMD's D3D12 driver starts a frame-timing
//! thread once a process has drawn and presented two frames. The thread waits
//! on each presented frame's GPU fence, and once it has caught up it polls for
//! the next frame with `Sleep(0)`, a whole CPU core, until another frame is
//! presented. Games present continuously and never notice; a wallpaper that
//! pauses (a clock between ticks, an animation that ended, a scene covered by
//! windows) would burn a core for as long as it rests. It does not depend on
//! any driver setting (Anti-Lag, the overlay and metrics all off still spin)
//! nor on wgpu: a bare D3D12 program shows it too. A process that renders with
//! D3D12 but presents only through D3D11 never starts the thread (measured on
//! an RX 5700 XT, driver 32.0.x: 100% of a core at rest before, 0% after).
//!
//! Cost: one GPU copy of the output per frame (about 0.1 ms at 4K), one
//! output-sized texture per output, and the D3D11 device.
//!
//! Ordering, with one shared fence:
//! 1. The D3D12 queue waits (GPU-side) until D3D11 has finished copying the
//!    previous frames, so drawing never overwrites a texture being copied.
//! 2. wgpu draws and submits; the render thread waits for it on the CPU.
//! 3. D3D11 copies every output's texture into its back buffer, signals the
//!    fence, and the render thread waits for that too.
//! 4. Every swapchain presents.
//!
//! The CPU waits are deliberate: with GPU work pending at `Present`, drivers
//! may busy-wait inside it (measured on AMD: 0.6 to 3 ms of CPU per present),
//! while waiting on a fence sleeps on a kernel event.

use crate::{Gpu, GpuError, SURFACE_VIEW_FORMAT};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use walrus_core::SizeU;
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, HMODULE, HWND, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

/// Result of presenting one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentOutcome {
    Presented,
    /// Nothing was drawn; try again next deadline (occluded, timeout).
    Skipped,
    /// The surface must be recreated (window gone or swapchain lost).
    Lost,
}

/// Longest the render thread blocks on the GPU (a hung GPU must not hang it;
/// device loss is reported separately).
const GPU_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_millis(250);

/// Back buffers per swapchain: the one shown and the one being filled.
const BUFFERS: u32 = 2;

/// The Direct3D 11 device that shows frames, shared by every output.
pub struct Presenter {
    d3d12: ID3D12Device,
    queue: ID3D12CommandQueue,
    factory: IDXGIFactory2,
    device: ID3D11Device5,
    context: ID3D11DeviceContext4,
    /// Signalled by D3D11 when its copies are done; seen by D3D12 as `fence12`.
    fence11: ID3D11Fence,
    fence12: ID3D12Fence,
    /// Last value D3D11 signalled.
    copies: AtomicU64,
    /// Set when the fence reaches a value the render thread waits for.
    event: HANDLE,
    /// The D3D11 device was removed: the renderer must be rebuilt.
    lost: AtomicBool,
}

impl std::fmt::Debug for Presenter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Presenter").field("copies", &self.copies).field("lost", &self.lost).finish_non_exhaustive()
    }
}

// SAFETY: D3D12 objects and D3D11 fences are free-threaded, and the D3D11
// device is multithread-protected, so its immediate context serializes calls
// from different threads. The event is a plain kernel handle.
unsafe impl Send for Presenter {}
// SAFETY: as above.
unsafe impl Sync for Presenter {}

impl Presenter {
    /// Creates the D3D11 device on the adapter wgpu draws with.
    pub(crate) fn new(gpu: &Gpu) -> Result<Self, GpuError> {
        let err = |what: &str, e: windows::core::Error| GpuError::Present(format!("{what}: {e}"));
        // SAFETY: we clone COM pointers out of wgpu's live hal device; it keeps
        // its own references. The rest is standard device and fence creation
        // with locals as out-parameters.
        unsafe {
            let hal = gpu.device.as_hal::<wgpu::hal::api::Dx12>().ok_or_else(|| GpuError::Present("not running on Direct3D 12".into()))?;
            let d3d12 = hal.raw_device().clone();
            let queue = hal.raw_queue().clone();
            drop(hal);
            let luid = d3d12.GetAdapterLuid();
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(|e| err("DXGI factory", e))?;
            let adapter: IDXGIAdapter = factory.EnumAdapterByLuid(luid).map_err(|e| err("finding the adapter", e))?;
            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| err("Direct3D 11 device", e))?;
            let missing = || GpuError::Present("Direct3D 11 device was not created".into());
            let device: ID3D11Device5 = device.ok_or_else(missing)?.cast().map_err(|e| err("Direct3D 11.4 device", e))?;
            let context: ID3D11DeviceContext4 = context.ok_or_else(missing)?.cast().map_err(|e| err("Direct3D 11.4 context", e))?;
            let mt: ID3D11Multithread = device.cast().map_err(|e| err("multithread protection", e))?;
            let _ = mt.SetMultithreadProtected(true);
            // At most one frame queued per swapchain: lowest latency and memory.
            if let Ok(dxgi) = device.cast::<IDXGIDevice1>() {
                let _ = dxgi.SetMaximumFrameLatency(1);
            }
            let fence12: ID3D12Fence = d3d12.CreateFence(0, D3D12_FENCE_FLAG_SHARED).map_err(|e| err("shared fence", e))?;
            let handle = d3d12.CreateSharedHandle(&fence12, None, GENERIC_ALL.0, None).map_err(|e| err("sharing the fence", e))?;
            let mut fence11: Option<ID3D11Fence> = None;
            let opened = device.OpenSharedFence(handle, &mut fence11);
            let _ = CloseHandle(handle);
            opened.map_err(|e| err("opening the shared fence", e))?;
            let fence11 = fence11.ok_or_else(|| GpuError::Present("shared fence was not opened".into()))?;
            let event = CreateEventW(None, false, false, None).map_err(|e| err("event", e))?;
            tracing::debug!("presenting through Direct3D 11");
            Ok(Self {
                d3d12,
                queue,
                factory: factory.cast().map_err(|e| err("DXGI factory 2", e))?,
                device,
                context,
                fence11,
                fence12,
                copies: AtomicU64::new(0),
                event,
                lost: AtomicBool::new(false),
            })
        }
    }

    /// Whether the D3D11 device was removed (the renderer must be rebuilt).
    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }

    /// Waits on the CPU until the GPU has completed `value` on the shared
    /// fence (or the time limit passed).
    fn wait_fence(&self, value: u64) {
        // SAFETY: valid fence and event; the event is auto-reset and only used here.
        unsafe {
            if self.fence11.GetCompletedValue() >= value {
                return;
            }
            if self.fence11.SetEventOnCompletion(value, self.event).is_ok()
                && WaitForSingleObject(self.event, GPU_WAIT_LIMIT.as_millis() as u32) != WAIT_OBJECT_0
            {
                tracing::warn!("Direct3D 11 copy did not finish in time");
            }
        }
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        // SAFETY: we created the event and close it once.
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

/// The texture an output is drawn into, seen by both devices.
struct Target {
    texture: wgpu::Texture,
    d3d11: ID3D11Texture2D,
}

impl Target {
    fn new(gpu: &Gpu, p: &Presenter, size: SizeU) -> Result<Self, GpuError> {
        let err = |what: &str, e: windows::core::Error| GpuError::Present(format!("{what}: {e}"));
        // SAFETY: creates a shared committed texture on wgpu's device and opens
        // it on the D3D11 device; out-parameters are locals.
        unsafe {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: size.width as u64,
                Height: size.height,
                DepthOrArraySize: 1,
                MipLevels: 1,
                // Typeless, so wgpu can render through an sRGB view and D3D11
                // can copy it into a plain BGRA back buffer.
                Format: DXGI_FORMAT_B8G8R8A8_TYPELESS,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                // Simultaneous access: no state transitions between the two
                // devices (it decays to COMMON after every submission and is
                // promoted to render target implicitly), ordering is by fence.
                Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
                Alignment: 0,
            };
            let mut resource: Option<ID3D12Resource> = None;
            p.d3d12
                .CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                    D3D12_HEAP_FLAG_SHARED,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut resource,
                )
                .map_err(|e| err("output texture", e))?;
            let resource = resource.ok_or_else(|| GpuError::Present("output texture was not created".into()))?;
            let handle =
                p.d3d12.CreateSharedHandle(&resource, None, GENERIC_ALL.0, None).map_err(|e| err("sharing the output texture", e))?;
            let opened: windows::core::Result<ID3D11Texture2D> = p.device.OpenSharedResource1(handle);
            let _ = CloseHandle(handle);
            let d3d11 = opened.map_err(|e| err("opening the output texture", e))?;

            let extent = wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 };
            let format = wgpu::TextureFormat::Bgra8Unorm;
            let hal = wgpu::hal::dx12::Device::texture_from_raw(resource, format, wgpu::TextureDimension::D2, extent, 1, 1, None);
            let wgpu_desc = wgpu::TextureDescriptor {
                label: Some("output"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[SURFACE_VIEW_FORMAT],
                texture_binding_view_dimension: None,
            };
            // "Already a render target": with simultaneous access the texture is
            // promoted to one implicitly, so wgpu must not issue barriers for it.
            let texture =
                gpu.device.create_texture_from_hal::<wgpu::hal::api::Dx12>(hal, &wgpu_desc, wgpu::TextureUses::COLOR_TARGET, false);
            Ok(Self { texture, d3d11 })
        }
    }
}

/// One output window's swapchain and the texture its frames are drawn into.
pub struct OutputSurface {
    presenter: Arc<Presenter>,
    swapchain: IDXGISwapChain1,
    target: Target,
    size: SizeU,
}

impl std::fmt::Debug for OutputSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputSurface").field("size", &self.size).finish_non_exhaustive()
    }
}

impl OutputSurface {
    /// Creates a swapchain for `target` (an output window).
    pub fn new<T: HasWindowHandle>(gpu: &Gpu, target: T, size: SizeU) -> Result<Self, GpuError> {
        let presenter = gpu.presenter()?;
        let hwnd = match target.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => HWND(h.hwnd.get() as *mut _),
            _ => return Err(GpuError::SurfaceUnsupported),
        };
        let size = SizeU::new(size.width.max(1), size.height.max(1));
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.width,
            Height: size.height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: BUFFERS,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            ..Default::default()
        };
        // SAFETY: valid device, factory and window handle (kept alive by the
        // platform thread until the surface is dropped).
        let swapchain = unsafe {
            let sc = presenter
                .factory
                .CreateSwapChainForHwnd(&presenter.device, hwnd, &desc, None, None)
                .map_err(|e| GpuError::Present(format!("swapchain: {e}")))?;
            // The window belongs to the desktop: DXGI must not react to Alt+Enter on it.
            let _ = presenter.factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES);
            sc
        };
        let target = Target::new(gpu, &presenter, size)?;
        Ok(Self { presenter, swapchain, target, size })
    }

    pub fn size(&self) -> SizeU {
        self.size
    }

    pub fn resize(&mut self, gpu: &Gpu, size: SizeU) {
        if size.is_empty() || size == self.size {
            return;
        }
        // SAFETY: no back buffer references are held between frames.
        let resized =
            unsafe { self.swapchain.ResizeBuffers(BUFFERS, size.width, size.height, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0)) };
        if let Err(e) = resized {
            tracing::error!("resizing a swapchain: {e}");
            return;
        }
        match Target::new(gpu, &self.presenter, size) {
            Ok(t) => {
                self.target = t;
                self.size = size;
            }
            Err(e) => tracing::error!("{e}"),
        }
    }

    /// The texture to draw the next frame into.
    ///
    /// Returns `Err(Lost)` when the swapchain must be recreated.
    pub fn acquire(&mut self, _gpu: &Gpu) -> Result<AcquiredFrame, PresentOutcome> {
        if self.presenter.is_lost() {
            return Err(PresentOutcome::Lost);
        }
        // SAFETY: with flip-model swapchains on D3D11, buffer 0 is always the
        // current back buffer.
        let back: ID3D11Texture2D = unsafe { self.swapchain.GetBuffer(0) }.map_err(|e| {
            tracing::warn!("getting a back buffer: {e}");
            PresentOutcome::Lost
        })?;
        let view =
            self.target.texture.create_view(&wgpu::TextureViewDescriptor { format: Some(SURFACE_VIEW_FORMAT), ..Default::default() });
        Ok(AcquiredFrame { view, back, source: self.target.d3d11.clone(), swapchain: self.swapchain.clone() })
    }
}

/// An output's texture, ready to be drawn into and then presented with
/// [`present_frames`].
pub struct AcquiredFrame {
    view: wgpu::TextureView,
    back: ID3D11Texture2D,
    source: ID3D11Texture2D,
    swapchain: IDXGISwapChain1,
}

impl std::fmt::Debug for AcquiredFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcquiredFrame").finish_non_exhaustive()
    }
}

impl AcquiredFrame {
    /// Render-target view of the output texture (in [`SURFACE_VIEW_FORMAT`]).
    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }
}

/// Submits `commands`, waits until the GPU has executed them, then copies
/// and presents every frame (see the module docs for the ordering).
pub fn present_frames(gpu: &Gpu, commands: impl IntoIterator<Item = wgpu::CommandBuffer>, frames: Vec<AcquiredFrame>) {
    let presenter = match (frames.is_empty(), gpu.presenter()) {
        (false, Ok(p)) => p,
        _ => {
            gpu.queue.submit(commands);
            return;
        }
    };
    let copied = presenter.copies.load(Ordering::Relaxed);
    // SAFETY: valid queue and fence; Wait only enqueues a GPU-side wait,
    // ahead of the submission below on the same queue.
    if let Err(e) = unsafe { presenter.queue.Wait(&presenter.fence12, copied) } {
        tracing::error!("ID3D12CommandQueue::Wait: {e}");
    }
    let index = gpu.queue.submit(commands);
    if let Err(e) = gpu.device.poll(wgpu::PollType::Wait { submission_index: index, timeout: Some(GPU_WAIT_LIMIT) }) {
        // Copy anyway: at worst the frame shows late or torn.
        tracing::warn!("waiting for the GPU before present: {e}");
    }
    let value = copied + 1;
    // SAFETY: valid context and textures of identical size and format family.
    unsafe {
        for f in &frames {
            presenter.context.CopyResource(&f.back, &f.source);
        }
        if let Err(e) = presenter.context.Signal(&presenter.fence11, value) {
            tracing::error!("ID3D11DeviceContext4::Signal: {e}");
        }
        presenter.context.Flush();
    }
    presenter.copies.store(value, Ordering::Relaxed);
    presenter.wait_fence(value);
    for f in frames {
        let AcquiredFrame { view, back, source, swapchain } = f;
        drop((view, back, source));
        // SAFETY: presenting a live swapchain with no back buffer references held.
        let hr = unsafe { swapchain.Present(1, DXGI_PRESENT(0)) };
        if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
            // SAFETY: plain query on a live device.
            let reason = unsafe { presenter.device.GetDeviceRemovedReason() };
            tracing::error!("Direct3D 11 device lost ({hr:?}, {reason:?})");
            presenter.lost.store(true, Ordering::Relaxed);
        } else if hr.is_err() {
            tracing::warn!("Present: {hr:?}");
        }
    }
}
