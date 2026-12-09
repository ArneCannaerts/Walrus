//! One wgpu swapchain per output window (platforms other than Windows; on
//! Windows, `surface.rs` presents through Direct3D 11, see there).

use crate::{Gpu, GpuError, SURFACE_VIEW_FORMAT};
use walrus_core::SizeU;

/// Result of presenting one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentOutcome {
    Presented,
    /// Nothing was drawn; try again next deadline (occluded, timeout).
    Skipped,
    /// The surface must be recreated (window gone or swapchain lost).
    Lost,
}

#[derive(Debug)]
pub struct OutputSurface {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

impl OutputSurface {
    /// Creates a surface for `target` (an output window).
    pub fn new<T>(gpu: &Gpu, target: T, size: SizeU) -> Result<Self, GpuError>
    where
        T: wgpu::WindowHandle + raw_window_handle::HasDisplayHandle + 'static,
    {
        let surface = gpu.instance.create_surface(target)?;
        if !gpu.adapter.is_surface_supported(&surface) {
            return Err(GpuError::SurfaceUnsupported);
        }
        let caps = surface.get_capabilities(&gpu.adapter);
        let format = if caps.formats.contains(&wgpu::TextureFormat::Bgra8Unorm) {
            wgpu::TextureFormat::Bgra8Unorm
        } else {
            caps.formats[0].remove_srgb_suffix()
        };
        let defaults =
            surface.get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1)).ok_or(GpuError::SurfaceUnsupported)?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            // Fifo: vsync, never tears, never renders frames nobody sees.
            present_mode: wgpu::PresentMode::Fifo,
            // One frame in flight: lowest latency and memory; we are never GPU-bound.
            desired_maximum_frame_latency: 1,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![SURFACE_VIEW_FORMAT],
            ..defaults
        };
        surface.configure(&gpu.device, &config);
        Ok(Self { surface, config })
    }

    pub fn size(&self) -> SizeU {
        SizeU::new(self.config.width, self.config.height)
    }

    pub fn resize(&mut self, gpu: &Gpu, size: SizeU) {
        if size.is_empty() || size == self.size() {
            return;
        }
        self.config.width = size.width;
        self.config.height = size.height;
        self.surface.configure(&gpu.device, &self.config);
    }

    /// Acquires the next back buffer to draw into.
    ///
    /// Returns `Err(Skipped)` when there is nothing to draw into right now
    /// (occluded, timeout, or the swapchain was just reconfigured) and
    /// `Err(Lost)` when the surface must be recreated.
    pub fn acquire(&mut self, gpu: &Gpu) -> Result<AcquiredFrame, PresentOutcome> {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&gpu.device, &self.config);
                return Err(PresentOutcome::Skipped);
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return Err(PresentOutcome::Skipped),
            wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Validation => return Err(PresentOutcome::Lost),
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor { format: Some(SURFACE_VIEW_FORMAT), ..Default::default() });
        Ok(AcquiredFrame { frame, view })
    }
}

/// A back buffer acquired from an [`OutputSurface`], ready to be drawn into.
///
/// Frames are presented with [`present_frames`], after the work that draws
/// them has been submitted.
#[derive(Debug)]
pub struct AcquiredFrame {
    frame: wgpu::SurfaceTexture,
    view: wgpu::TextureView,
}

impl AcquiredFrame {
    /// Render-target view of the back buffer (in [`SURFACE_VIEW_FORMAT`]).
    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }
}

/// Submits `commands`, waits until the GPU has executed them, then presents
/// every frame.
///
/// The waits are deliberate. When there is GPU work pending at `Present`
/// time (the frame's own rendering, or the previous `Present` on the same
/// queue), some drivers busy-wait inside `Present`: measured on AMD's D3D12
/// driver, it polls with `Sleep(0)` and `QueryPerformanceCounter`, costing
/// 0.6 to 3 ms of CPU per present even for a solid fill. Waiting on a fence
/// first blocks on a kernel event instead, so the render thread sleeps for
/// the (sub-millisecond) GPU time and `Present` returns quickly. Drawing every
/// output in one submission means one wait for the rendering; outputs after
/// the first each add one short wait for the previous present.
///
/// Measured on the development machine (RX 5700 XT, two monitors), whole
/// process: 4K30 video went from 25% to 3% of one core.
pub fn present_frames(gpu: &Gpu, commands: impl IntoIterator<Item = wgpu::CommandBuffer>, frames: Vec<AcquiredFrame>) {
    let mut index = gpu.queue.submit(commands);
    for (i, f) in frames.into_iter().enumerate() {
        // Before the first present: wait for the rendering. Before later
        // ones: wait for the previous present (an empty submission completes
        // after everything queued before it).
        if i > 0 {
            index = gpu.queue.submit([]);
        }
        wait_for(gpu, index.take());
        drop(f.view);
        gpu.queue.present(f.frame);
    }
}

/// Waits for `index` (or, if the submit failed and there is none, for the
/// latest submission).
fn wait_for(gpu: &Gpu, index: Option<wgpu::SubmissionIndex>) {
    if let Err(e) = gpu.device.poll(wgpu::PollType::Wait { submission_index: index, timeout: Some(GPU_WAIT_LIMIT) }) {
        // Present anyway: at worst the driver waits inside Present.
        tracing::warn!("waiting for the GPU before present: {e}");
    }
}

/// Longest we block on the GPU before presenting anyway (a hung GPU must not
/// hang the render thread; device loss is reported separately).
const GPU_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_millis(250);
