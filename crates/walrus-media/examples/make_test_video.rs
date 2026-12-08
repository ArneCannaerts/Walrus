//! Writes a synthetic H.264 MP4 with Media Foundation's encoder, for tests and
//! benchmarks: moving colour bars, a sweeping bar and a frame counter strip,
//! so dropped or repeated frames and wrong colours are easy to see.
//!
//! `cargo run -p walrus-media --example make_test_video -- out.mp4 1920 1080 60 10`

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::HSTRING;

fn main() -> windows::core::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let out = args.get(1).cloned().unwrap_or_else(|| "target/test_1080p60.mp4".into());
    let w: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1920);
    let h: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1080);
    let fps: u32 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(60);
    let secs: u32 = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(10);
    let path = std::path::absolute(&out).expect("path");
    let _ = std::fs::remove_file(&path);

    // SAFETY: plain Media Foundation sink-writer usage on one thread.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path.as_os_str()), None, &attrs)?;

        let size = ((w as u64) << 32) | h as u64;
        let rate = ((fps as u64) << 32) | 1;
        let out_type = MFCreateMediaType()?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        out_type.SetUINT32(&MF_MT_AVG_BITRATE, (w * h * fps / 8).max(2_000_000))?;
        out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        out_type.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        out_type.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        let stream = writer.AddStream(&out_type)?;

        let in_type = MFCreateMediaType()?;
        in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        in_type.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        in_type.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
        in_type.SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4)?; // top-down rows
        writer.SetInputMediaType(stream, &in_type, None)?;
        writer.BeginWriting()?;

        let frame_len = (w * h * 4) as usize;
        let duration = 10_000_000i64 / fps as i64;
        let frames = fps * secs;
        for n in 0..frames {
            let buffer = MFCreateMemoryBuffer(frame_len as u32)?;
            let mut ptr = std::ptr::null_mut();
            buffer.Lock(&mut ptr, None, None)?;
            let px = std::slice::from_raw_parts_mut(ptr, frame_len);
            draw(px, w, h, n, fps);
            buffer.Unlock()?;
            buffer.SetCurrentLength(frame_len as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(n as i64 * duration)?;
            sample.SetSampleDuration(duration)?;
            writer.WriteSample(stream, &sample)?;
        }
        writer.Finalize()?;
        MFShutdown()?;
    }
    println!("wrote {} ({w}x{h} @ {fps} fps, {secs} s)", path.display());
    Ok(())
}

/// BGRA rows, top-down.
fn draw(px: &mut [u8], w: u32, h: u32, n: u32, fps: u32) {
    let bars: [[u8; 3]; 7] = [[192, 192, 192], [0, 192, 192], [192, 192, 0], [0, 192, 0], [192, 0, 192], [0, 0, 192], [192, 0, 0]];
    let shift = (n * w / (fps * 4)) % w; // bars scroll once every 4 s
    let sweep = (n % fps) * w / fps; // vertical bar crosses every second
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let mut c = bars[(((x + shift) % w) * 7 / w) as usize];
            if y < h / 10 {
                // Frame counter strip: binary bits of n, MSB left, 12 bits.
                let bit = 11 - (x * 12 / w).min(11);
                c = if (n >> bit) & 1 == 1 { [255, 255, 255] } else { [16, 16, 16] };
            } else if x.abs_diff(sweep) < (w / 200).max(2) {
                c = [255, 255, 255];
            }
            px[i] = c[0];
            px[i + 1] = c[1];
            px[i + 2] = c[2];
            px[i + 3] = 255;
        }
    }
}
