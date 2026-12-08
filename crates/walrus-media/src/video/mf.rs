//! Media Foundation decoder (D3D11 side of the zero-copy path).
//!
//! Setup happens in [`Decoder::open`] on the caller's thread so errors (missing
//! file, unsupported codec) are reported immediately. The decode loop then
//! runs on its own thread:
//!
//! 1. `IMFSourceReader::ReadSample` produces a GPU texture (hardware decode via
//!    DXVA). We ask for NV12, the decoders' native format, so Media Foundation
//!    inserts no video processor; the renderer converts to RGB. Only when the
//!    decoder cannot produce NV12 (10-bit video) does the reader convert to
//!    BGRA with the D3D11 video processor.
//! 2. The D3D11 context waits (GPU-side) until the renderer released the slot,
//!    copies the frame into the slot's shared texture and signals the ready fence.
//!
//! The CPU never touches pixel data.

use super::{SLOTS, Shared, VideoInfo};
use crate::{MediaError, Result};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use walrus_core::SizeU;
use walrus_render::interop::SharedFence;
use walrus_render::video::{FrameConverter, FrameFormat, YuvMatrix};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{GUID, HSTRING, Interface};

const FIRST_VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const MEDIA_SOURCE: u32 = MF_SOURCE_READER_MEDIASOURCE.0 as u32;

/// Keeps Media Foundation started for as long as it lives.
struct MfRuntime;

impl MfRuntime {
    fn start() -> Result<Self> {
        // SAFETY: MFStartup is reference counted and paired with MFShutdown in Drop.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL)? };
        Ok(MfRuntime)
    }
}

impl Drop for MfRuntime {
    fn drop(&mut self) {
        // SAFETY: pairs the MFStartup above.
        unsafe {
            let _ = MFShutdown();
        }
    }
}

pub(super) struct Decoder {
    // Field order matters: COM objects are released before Media Foundation shuts down.
    reader: IMFSourceReader,
    context: ID3D11DeviceContext4,
    _manager: IMFDXGIDeviceManager,
    slots: Vec<ID3D11Texture2D>,
    slot_handles: Vec<HANDLE>,
    ready_fence: ID3D11Fence,
    release_fence: ID3D11Fence,
    /// Region of the decoded frame that is picture (decoders pad, e.g. 1088 rows).
    aperture: D3D11_BOX,
    info: VideoInfo,
    frame_duration: Duration,
    _runtime: MfRuntime,
}

// SAFETY: every COM object here is used by exactly one thread at a time (first
// the opener, then the decode thread it is moved to). The D3D11 device is
// multithread-protected because Media Foundation uses it from its own threads.
unsafe impl Send for Decoder {}

fn d3d11_device_on(luid: LUID) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    // SAFETY: standard device creation; out-params are locals.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let adapter: IDXGIAdapter = factory.EnumAdapterByLuid(luid)?;
        let mut device = None;
        let mut context = None;
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let device = device.ok_or_else(|| MediaError::Video("D3D11 device was not created".into()))?;
        let context = context.ok_or_else(|| MediaError::Video("D3D11 context was not created".into()))?;
        // Media Foundation calls into the device from its own worker threads.
        let mt: ID3D11Multithread = device.cast()?;
        let _ = mt.SetMultithreadProtected(true);
        Ok((device, context))
    }
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

impl Decoder {
    /// `nv12`: whether the renderer can take NV12 frames; if not, frames are
    /// converted to BGRA by Media Foundation.
    pub(super) fn open(path: &Path, luid: LUID, ready: &SharedFence, release: &SharedFence, nv12: bool) -> Result<Self> {
        if !path.is_file() {
            return Err(MediaError::Io {
                path: path.display().to_string(),
                source: std::io::Error::new(std::io::ErrorKind::NotFound, "file not found"),
            });
        }
        let runtime = MfRuntime::start()?;
        let (device, context) = d3d11_device_on(luid)?;
        // SAFETY: Media Foundation setup with valid objects; every out-param is a local.
        unsafe {
            let mut token = 0u32;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.ok_or_else(|| MediaError::Video("no DXGI device manager".into()))?;
            manager.ResetDevice(&device, token)?;

            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 4)?;
            let attrs = attrs.ok_or_else(|| MediaError::Video("no attribute store".into()))?;
            attrs.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &manager)?;
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            // Lets the reader convert to BGRA on the GPU when the decoder cannot
            // produce NV12. With NV12 output it inserts nothing.
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            attrs.SetUINT32(&MF_SOURCE_READER_DISABLE_DXVA, 0)?;

            let url = HSTRING::from(path.as_os_str());
            let reader =
                MFCreateSourceReaderFromURL(&url, &attrs).map_err(|e| MediaError::Video(format!("cannot open {}: {e}", path.display())))?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(FIRST_VIDEO, true)?;

            let native = reader
                .GetNativeMediaType(FIRST_VIDEO, 0)
                .map_err(|e| MediaError::Video(format!("{} has no video stream: {e}", path.display())))?;
            let frame_rate = native.GetUINT64(&MF_MT_FRAME_RATE).ok().map(unpack).and_then(|(n, d)| (d != 0).then(|| n as f64 / d as f64));

            let output = |subtype: &GUID| -> windows::core::Result<()> {
                let out = MFCreateMediaType()?;
                out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                out.SetGUID(&MF_MT_SUBTYPE, subtype)?;
                reader.SetCurrentMediaType(FIRST_VIDEO, None, &out)
            };
            let nv12 = nv12 && output(&MFVideoFormat_NV12).is_ok();
            if !nv12 {
                output(&MFVideoFormat_ARGB32)
                    .map_err(|e| MediaError::Video(format!("no decoder for {} on this PC: {e}", path.display())))?;
            }
            let current = reader.GetCurrentMediaType(FIRST_VIDEO)?;
            let (w, h) = unpack(current.GetUINT64(&MF_MT_FRAME_SIZE)?);
            let mut aperture = display_aperture(&current).unwrap_or(D3D11_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 });
            let size = SizeU::new(aperture.right - aperture.left, aperture.bottom - aperture.top);
            let format = if nv12 {
                FrameFormat::Nv12 { matrix: yuv_matrix(&current).unwrap_or(YuvMatrix::default_for(size)), full_range: full_range(&current) }
            } else {
                FrameFormat::Bgra
            };
            let slot_size = FrameConverter::slot_size(size, format);
            // NV12 copies need even sizes; decoded surfaces are padded to
            // whole macroblocks, so the rounded box stays inside them.
            aperture.right = (aperture.left + slot_size.width).min(w);
            aperture.bottom = (aperture.top + slot_size.height).min(h);

            let duration = reader
                .GetPresentationAttribute(MEDIA_SOURCE, &MF_PD_DURATION)
                .ok()
                .and_then(|v| u64::try_from(&v).ok())
                .map(|hns| Duration::from_nanos(hns * 100));

            let hardware = is_hardware(&reader);

            // Shared frame slots.
            let desc = D3D11_TEXTURE2D_DESC {
                Width: slot_size.width,
                Height: slot_size.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: if nv12 { DXGI_FORMAT_NV12 } else { DXGI_FORMAT_B8G8R8A8_UNORM },
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
            };
            let mut slots = Vec::with_capacity(SLOTS);
            let mut slot_handles = Vec::with_capacity(SLOTS);
            for _ in 0..SLOTS {
                let mut tex = None;
                device.CreateTexture2D(&desc, None, Some(&mut tex))?;
                let tex = tex.ok_or_else(|| MediaError::Video("texture creation failed".into()))?;
                let res: IDXGIResource1 = tex.cast()?;
                let handle = res.CreateSharedHandle(None, (DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE).0, None)?;
                slots.push(tex);
                slot_handles.push(handle);
            }

            let device5: ID3D11Device5 = device.cast()?;
            let mut ready_fence: Option<ID3D11Fence> = None;
            device5.OpenSharedFence(ready.handle(), &mut ready_fence)?;
            let mut release_fence: Option<ID3D11Fence> = None;
            device5.OpenSharedFence(release.handle(), &mut release_fence)?;
            let context: ID3D11DeviceContext4 = context.cast()?;

            Ok(Decoder {
                reader,
                context,
                _manager: manager,
                slots,
                slot_handles,
                ready_fence: ready_fence.ok_or_else(|| MediaError::Video("shared fence".into()))?,
                release_fence: release_fence.ok_or_else(|| MediaError::Video("shared fence".into()))?,
                aperture,
                info: VideoInfo { size, frame_rate, duration, hardware, format },
                frame_duration: Duration::from_secs_f64(1.0 / frame_rate.unwrap_or(30.0).max(1.0)),
                _runtime: runtime,
            })
        }
    }

    pub(super) fn info(&self) -> &VideoInfo {
        &self.info
    }

    pub(super) fn slot_handle(&self, i: usize) -> HANDLE {
        self.slot_handles[i]
    }

    /// Closes the NT handles once the renderer has opened them.
    pub(super) fn close_slot_handles(&self) {
        for h in &self.slot_handles {
            // SAFETY: handles we created; the D3D12 side holds its own reference now.
            unsafe {
                let _ = CloseHandle(*h);
            }
        }
    }

    /// The decode loop. Runs until the player is dropped or an error occurs.
    pub(super) fn run(self, shared: Arc<Shared>) {
        // SAFETY: COM must be initialized on every thread that uses Media Foundation.
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if let Err(e) = self.decode_loop(&shared) {
            shared.fail(e.to_string());
        }
        drop(self);
        if com.is_ok() {
            // SAFETY: pairs the successful CoInitializeEx above, after all COM objects are released.
            unsafe { CoUninitialize() };
        }
    }

    fn decode_loop(&self, shared: &Shared) -> Result<()> {
        let mut next_slot = 0usize;
        let mut ready_value = 0u64;
        let mut loop_base = Duration::ZERO;
        let mut last_pts = Duration::ZERO;
        let mut empty_reads = 0u32;

        while let Some((slot, release)) = shared.wait_for_slot(&mut next_slot) {
            let mut flags = 0u32;
            let mut timestamp = 0i64;
            let mut sample: Option<IMFSample> = None;
            // SAFETY: synchronous read on the reader we own; out-params are locals.
            unsafe {
                self.reader.ReadSample(FIRST_VIDEO, 0, None, Some(&mut flags), Some(&mut timestamp), Some(&mut sample))?;
            }
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                return Err(MediaError::Video("the decoder reported a stream error".into()));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                // Loop: continue media time after the last frame.
                loop_base = last_pts + self.frame_duration;
                // SAFETY: seeking to the start with a VT_I8 position in 100 ns units.
                unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(0i64))? };
                continue;
            }
            let Some(sample) = sample else {
                // Stream ticks / gaps produce no sample; avoid spinning on a broken file.
                empty_reads += 1;
                if empty_reads > 1000 {
                    return Err(MediaError::Video("the video produced no frames".into()));
                }
                continue;
            };
            empty_reads = 0;
            if shared.should_stop() {
                break;
            }
            let pts = loop_base + Duration::from_nanos(timestamp.max(0) as u64 * 100);
            last_pts = pts;

            // SAFETY: the sample comes from a reader bound to our D3D11 device, so
            // its buffer is a DXGI surface on that device. The copy is ordered after
            // the renderer's release and before our ready signal on the GPU.
            unsafe {
                let buffer = sample.GetBufferByIndex(0)?;
                let dxgi: IMFDXGIBuffer = buffer.cast()?;
                let mut tex: Option<ID3D11Texture2D> = None;
                dxgi.GetResource(&ID3D11Texture2D::IID, &mut tex as *mut _ as *mut _)?;
                let tex = tex.ok_or_else(|| MediaError::Video("sample without texture".into()))?;
                let sub = dxgi.GetSubresourceIndex()?;
                self.context.Wait(&self.release_fence, release)?;
                self.context.CopySubresourceRegion(&self.slots[slot], 0, 0, 0, 0, &tex, sub, Some(&self.aperture));
                ready_value += 1;
                self.context.Signal(&self.ready_fence, ready_value)?;
                self.context.Flush();
            }
            shared.push_frame(slot, pts, ready_value);
        }
        Ok(())
    }
}

/// Reads `MF_MT_MINIMUM_DISPLAY_APERTURE` (the picture area inside padded frames).
fn display_aperture(t: &IMFMediaType) -> Option<D3D11_BOX> {
    let mut area = MFVideoArea::default();
    // SAFETY: blob size matches MFVideoArea; failure leaves `area` unused.
    unsafe {
        t.GetBlob(
            &MF_MT_MINIMUM_DISPLAY_APERTURE,
            std::slice::from_raw_parts_mut(&mut area as *mut _ as *mut u8, size_of::<MFVideoArea>()),
            None,
        )
        .ok()?;
    }
    let x = area.OffsetX.value.max(0) as u32;
    let y = area.OffsetY.value.max(0) as u32;
    let (w, h) = (area.Area.cx.max(0) as u32, area.Area.cy.max(0) as u32);
    (w > 0 && h > 0).then_some(D3D11_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 })
}

/// The Y'CbCr matrix the file declares, if any.
fn yuv_matrix(t: &IMFMediaType) -> Option<YuvMatrix> {
    // SAFETY: plain attribute read.
    let value = unsafe { t.GetUINT32(&MF_MT_YUV_MATRIX) }.ok()?;
    let known = [
        (MFVideoTransferMatrix_BT709, YuvMatrix::Bt709),
        (MFVideoTransferMatrix_BT601, YuvMatrix::Bt601),
        (MFVideoTransferMatrix_SMPTE240M, YuvMatrix::Smpte240m),
        (MFVideoTransferMatrix_BT2020_10, YuvMatrix::Bt2020),
        (MFVideoTransferMatrix_BT2020_12, YuvMatrix::Bt2020),
    ];
    known.into_iter().find(|(m, _)| m.0 == value as i32).map(|(_, matrix)| matrix)
}

/// Whether the file uses full-range (0-255) levels; studio range otherwise.
fn full_range(t: &IMFMediaType) -> bool {
    // SAFETY: plain attribute read.
    let value = unsafe { t.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE) }.unwrap_or(0);
    MFNominalRange(value as i32) == MFNominalRange_0_255
}

/// Best-effort check whether the active decoder MFT is a hardware one.
fn is_hardware(reader: &IMFSourceReader) -> bool {
    // SAFETY: querying the transform behind the reader; all objects are released on return.
    unsafe {
        let Ok(ex) = reader.cast::<IMFSourceReaderEx>() else { return false };
        for i in 0..8 {
            let mut category = GUID::zeroed();
            let mut transform: Option<IMFTransform> = None;
            if ex.GetTransformForStream(FIRST_VIDEO, i, Some(&mut category), &mut transform).is_err() {
                break;
            }
            let Some(transform) = transform else { break };
            if category == MFT_CATEGORY_VIDEO_DECODER
                && let Ok(attrs) = transform.GetAttributes()
            {
                if let Ok(len) = attrs.GetStringLength(&MFT_ENUM_HARDWARE_URL_Attribute) {
                    return len > 0;
                }
                // Hardware MFTs are also marked as D3D11-aware.
                return attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0;
            }
        }
        false
    }
}
