//! D3D12 interop for zero-copy video.
//!
//! Media Foundation decodes on a D3D11 device. Frames reach wgpu without a CPU
//! copy: the decoder copies each frame (GPU to GPU) into one of a few textures
//! created as shared NT handles, which are opened here in D3D12 and wrapped as
//! wgpu textures through `wgpu-hal`. Two shared fences order the work:
//!
//! * the decoder signals *frame ready* after its copy; the render queue waits
//!   on it before sampling the frame;
//! * the render queue signals *frame released* after each submit; the decoder
//!   waits on it (GPU-side) before overwriting a slot.
//!
//! Everything unsafe about the video path on the render side lives here.

use crate::Gpu;
use walrus_core::SizeU;
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, LUID};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

#[derive(Debug, thiserror::Error)]
pub enum InteropError {
    #[error("the GPU device is not running on Direct3D 12")]
    NotDx12,
    #[error("Direct3D 12 call failed: {0}")]
    Windows(#[from] windows::core::Error),
}

/// A D3D12 fence shared with another device through an NT handle.
#[derive(Debug)]
pub struct SharedFence {
    fence: ID3D12Fence,
    handle: HANDLE,
}

// SAFETY: ID3D12Fence is free-threaded; the handle is a plain kernel handle.
unsafe impl Send for SharedFence {}
// SAFETY: as above.
unsafe impl Sync for SharedFence {}

impl SharedFence {
    /// NT handle for the other device (`ID3D11Device5::OpenSharedFence`). Owned by this fence.
    pub fn handle(&self) -> HANDLE {
        self.handle
    }

    /// Last value the GPU has completed.
    pub fn completed(&self) -> u64 {
        // SAFETY: plain query on a live fence.
        unsafe { self.fence.GetCompletedValue() }
    }
}

impl Drop for SharedFence {
    fn drop(&mut self) {
        // SAFETY: we created the handle and close it once.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

/// Raw D3D12 objects behind the wgpu device.
#[derive(Debug, Clone)]
pub struct VideoInterop {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    luid: LUID,
}

// SAFETY: D3D12 devices and command queues are free-threaded.
unsafe impl Send for VideoInterop {}
// SAFETY: as above.
unsafe impl Sync for VideoInterop {}

impl VideoInterop {
    pub fn new(gpu: &Gpu) -> Result<Self, InteropError> {
        // SAFETY: we only clone COM pointers out of the hal objects; wgpu keeps
        // ownership of its own references and the objects outlive this struct
        // because we hold references too.
        unsafe {
            let device = gpu.device.as_hal::<wgpu::hal::api::Dx12>().ok_or(InteropError::NotDx12)?;
            let raw_device = device.raw_device().clone();
            let raw_queue = device.raw_queue().clone();
            let luid = raw_device.GetAdapterLuid();
            Ok(Self { device: raw_device, queue: raw_queue, luid })
        }
    }

    /// LUID of the adapter; the decoder must create its D3D11 device on the same one.
    pub fn adapter_luid(&self) -> LUID {
        self.luid
    }

    pub fn create_shared_fence(&self) -> Result<SharedFence, InteropError> {
        // SAFETY: creating and sharing a fence on our device.
        unsafe {
            let fence: ID3D12Fence = self.device.CreateFence(0, D3D12_FENCE_FLAG_SHARED)?;
            let handle = self.device.CreateSharedHandle(&fence, None, GENERIC_ALL.0, None)?;
            Ok(SharedFence { fence, handle })
        }
    }

    /// Opens a texture shared by another device as a sampled wgpu texture.
    ///
    /// # Safety
    /// `handle` must be an NT handle to a 2D, single-mip, single-sample
    /// texture of exactly `size` and `format`, created with shader-resource
    /// binding on the same adapter. The caller keeps ownership of `handle`.
    pub unsafe fn import_texture(
        &self,
        gpu: &Gpu,
        handle: HANDLE,
        size: SizeU,
        format: wgpu::TextureFormat,
        label: &str,
    ) -> Result<wgpu::Texture, InteropError> {
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: caller guarantees `handle` names a compatible shared texture.
        unsafe { self.device.OpenSharedHandle(handle, &mut resource)? };
        let resource = resource.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
        let extent = wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 };
        // SAFETY: the resource matches the description (caller contract).
        let hal = unsafe { wgpu::hal::dx12::Device::texture_from_raw(resource, format, wgpu::TextureDimension::D2, extent, 1, 1, None) };
        let desc = wgpu::TextureDescriptor {
            label: Some(label),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        };
        // Shared resources start in COMMON. Textures are implicitly promoted
        // from COMMON to the shader-resource state on first read and decay back
        // after each ExecuteCommandLists, so telling wgpu "already a sampled
        // resource" means it never issues a barrier for it, which is exactly
        // what a read-only external texture needs.
        // SAFETY: hal texture created from this device's resource; contents are
        // defined by the decoder before any read (ordered by the shared fence).
        Ok(unsafe { gpu.device.create_texture_from_hal::<wgpu::hal::api::Dx12>(hal, &desc, wgpu::TextureUses::RESOURCE, true) })
    }

    /// Makes the render queue wait (GPU-side) until `fence` reaches `value`.
    /// Call before submitting work that samples the guarded texture.
    pub fn queue_wait(&self, fence: &SharedFence, value: u64) {
        // SAFETY: valid queue and fence; Wait only enqueues a GPU-side wait.
        if let Err(e) = unsafe { self.queue.Wait(&fence.fence, value) } {
            tracing::error!("ID3D12CommandQueue::Wait: {e}");
        }
    }

    /// Enqueues `fence = value` after all work submitted so far.
    pub fn queue_signal(&self, fence: &SharedFence, value: u64) {
        // SAFETY: valid queue and fence.
        if let Err(e) = unsafe { self.queue.Signal(&fence.fence, value) } {
            tracing::error!("ID3D12CommandQueue::Signal: {e}");
        }
    }

    /// The raw device, for callers that need to create shared objects themselves.
    pub fn raw_device(&self) -> &ID3D12Device {
        &self.device
    }

    /// Checks that `T` is reachable from the raw device (used in tests).
    pub fn device_as<T: Interface>(&self) -> Option<T> {
        self.device.cast().ok()
    }
}
