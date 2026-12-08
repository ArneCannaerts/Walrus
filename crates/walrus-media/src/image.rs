//! Static image decoding.

use crate::{MediaError, Result};
use fast_image_resize as fir;
use std::path::Path;
use std::sync::OnceLock;
use walrus_core::SizeU;
use walrus_core::color::{linear_to_srgb, srgb_to_linear};

/// Decoded pixels ready for upload: RGBA8, sRGB-encoded, premultiplied in linear light.
#[derive(Clone, Debug)]
pub struct DecodedImage {
    pub size: SizeU,
    /// Size of the original file before any downscale.
    pub source_size: SizeU,
    pub pixels: Vec<u8>,
}

/// Decodes `path`. When `fit_within` is given, images larger than needed to
/// *cover* that size are downscaled (high-quality Lanczos, SIMD), so an 8K photo
/// on a 1080p monitor occupies 1080p worth of memory, not 8K.
pub fn load_image(path: &Path, cover: Option<SizeU>) -> Result<DecodedImage> {
    let name = path.display().to_string();
    let reader = ::image::ImageReader::open(path)
        .map_err(|source| MediaError::Io { path: name.clone(), source })?
        .with_guessed_format()
        .map_err(|source| MediaError::Io { path: name.clone(), source })?;
    let img = reader.decode().map_err(|source| MediaError::Decode { path: name.clone(), source })?;
    let rgba = img.into_rgba8();
    let source_size = SizeU::new(rgba.width(), rgba.height());
    let mut size = source_size;
    let mut pixels = rgba.into_raw();

    if let Some(target) = cover.filter(|t| !t.is_empty()) {
        let scale = (target.width as f64 / size.width as f64).max(target.height as f64 / size.height as f64);
        if scale < 0.95 {
            let new = SizeU::new(((size.width as f64 * scale).ceil() as u32).max(1), ((size.height as f64 * scale).ceil() as u32).max(1));
            pixels = resize_rgba(&pixels, size, new)?;
            size = new;
        }
    }
    premultiply_srgb(&mut pixels);
    tracing::debug!("decoded {name}: {}x{} -> {}x{}", source_size.width, source_size.height, size.width, size.height);
    Ok(DecodedImage { size, source_size, pixels })
}

/// Resizes straight-alpha RGBA8 (fast_image_resize premultiplies internally for filtering).
pub fn resize_rgba(pixels: &[u8], from: SizeU, to: SizeU) -> Result<Vec<u8>> {
    let src = fir::images::Image::from_vec_u8(from.width, from.height, pixels.to_vec(), fir::PixelType::U8x4)
        .map_err(|e| MediaError::Resize(e.to_string()))?;
    let mut dst = fir::images::Image::new(to.width, to.height, fir::PixelType::U8x4);
    let opts = fir::ResizeOptions::new().resize_alg(fir::ResizeAlg::Convolution(fir::FilterType::Lanczos3));
    fir::Resizer::new().resize(&src, &mut dst, &opts).map_err(|e| MediaError::Resize(e.to_string()))?;
    Ok(dst.into_vec())
}

fn luts() -> &'static ([f32; 256], [u8; 4096]) {
    static LUTS: OnceLock<([f32; 256], [u8; 4096])> = OnceLock::new();
    LUTS.get_or_init(|| {
        let mut to_lin = [0f32; 256];
        for (i, v) in to_lin.iter_mut().enumerate() {
            *v = srgb_to_linear(i as f32 / 255.0);
        }
        let mut to_srgb = [0u8; 4096];
        for (i, v) in to_srgb.iter_mut().enumerate() {
            *v = (linear_to_srgb(i as f32 / 4095.0) * 255.0 + 0.5) as u8;
        }
        (to_lin, to_srgb)
    })
}

/// Premultiplies sRGB-encoded straight-alpha pixels in linear light, in place.
/// Fully opaque pixels (the common case) are left untouched.
pub fn premultiply_srgb(pixels: &mut [u8]) {
    let (to_lin, to_srgb) = luts();
    for p in pixels.as_chunks_mut::<4>().0 {
        let a = p[3];
        if a == 255 {
            continue;
        }
        if a == 0 {
            p[..3].fill(0);
            continue;
        }
        let af = a as f32 / 255.0;
        for c in &mut p[..3] {
            let lin = to_lin[*c as usize] * af;
            *c = to_srgb[((lin * 4095.0) + 0.5) as usize];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiply_keeps_opaque_and_zeroes_transparent() {
        let mut px = vec![200, 100, 50, 255, 200, 100, 50, 0];
        premultiply_srgb(&mut px);
        assert_eq!(&px[..4], &[200, 100, 50, 255]);
        assert_eq!(&px[4..], &[0, 0, 0, 0]);
    }

    #[test]
    fn premultiply_half_alpha_white_is_linear_half() {
        let mut px = vec![255, 255, 255, 128];
        premultiply_srgb(&mut px);
        // linear 0.502 -> sRGB ~ 188
        assert!((px[0] as i32 - 188).abs() <= 1, "{px:?}");
    }

    #[test]
    fn load_and_downscale() {
        let dir = std::env::temp_dir().join(format!("walrus-img-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.png");
        let img = ::image::RgbaImage::from_fn(400, 200, |x, _| ::image::Rgba([(x % 256) as u8, 0, 0, 255]));
        img.save(&path).unwrap();
        let d = load_image(&path, Some(SizeU::new(100, 100))).unwrap();
        // cover 100x100 from 400x200 -> scale 0.5 -> 200x100
        assert_eq!(d.size, SizeU::new(200, 100));
        assert_eq!(d.source_size, SizeU::new(400, 200));
        assert_eq!(d.pixels.len(), 200 * 100 * 4);
        let _ = std::fs::remove_dir_all(dir);
    }
}
