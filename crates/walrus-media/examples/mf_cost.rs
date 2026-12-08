//! Measures Media Foundation's own CPU cost per decoded frame, with and without
//! the D3D11 video processor (BGRA conversion), reading as fast as possible.
//! `cargo run --release -p walrus-media --example mf_cost -- target/test_2160p30.mp4`
use std::time::Instant;
use windows::Win32::Foundation::{FILETIME, HMODULE};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::core::{HSTRING, Interface};

fn cpu() -> f64 {
    let (mut a, mut b, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: querying our own process with valid out-pointers.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u).unwrap() };
    let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 1e7;
    f(k) + f(u)
}

fn run(path: &str, bgra: bool, d3d: bool) {
    // SAFETY: Media Foundation / D3D11 calls on one thread with valid arguments.
    unsafe {
        let mut dev = None;
        let mut ctx = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )
        .unwrap();
        let dev = dev.unwrap();
        let mt: ID3D11Multithread = dev.cast().unwrap();
        let _ = mt.SetMultithreadProtected(true);
        let mut token = 0;
        let mut mgr = None;
        MFCreateDXGIDeviceManager(&mut token, &mut mgr).unwrap();
        let mgr = mgr.unwrap();
        mgr.ResetDevice(&dev, token).unwrap();
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 4).unwrap();
        let attrs = attrs.unwrap();
        if d3d {
            attrs.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &mgr).unwrap();
        }
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1).unwrap();
        if bgra {
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1).unwrap();
        }
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attrs).unwrap();
        let fv = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false).unwrap();
        r.SetStreamSelection(fv, true).unwrap();
        let t = MFCreateMediaType().unwrap();
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
        t.SetGUID(&MF_MT_SUBTYPE, if bgra { &MFVideoFormat_ARGB32 } else { &MFVideoFormat_NV12 }).unwrap();
        r.SetCurrentMediaType(fv, None, &t).unwrap();
        let c0 = cpu();
        let t0 = Instant::now();
        let mut n = 0;
        while n < 150 {
            let mut flags = 0;
            let mut s = None;
            r.ReadSample(fv, 0, None, Some(&mut flags), None, Some(&mut s)).unwrap();
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
            if s.is_some() {
                n += 1;
            }
        }
        let c = cpu() - c0;
        let w = t0.elapsed().as_secs_f64();
        println!("bgra={bgra} d3d={d3d}: {n} frames, CPU {:.2} ms/frame, wall {:.2} ms/frame", c / n as f64 * 1e3, w / n as f64 * 1e3);
    }
}

fn main() {
    let path = std::path::absolute(std::env::args().nth(1).unwrap_or("target/test_2160p30.mp4".into())).unwrap();
    let path = path.to_str().unwrap();
    // SAFETY: COM and Media Foundation start-up on this thread.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).unwrap();
        MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
    }
    run(path, true, true);
    run(path, false, true);
    run(path, true, true);
    run(path, false, true);
}
