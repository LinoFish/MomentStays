//! Pure-Rust cross-platform 1:1 full-resolution Honor EHDR Gain Map reconstruction.
//!
//! Implements the empirically calibrated dual-track Honor official ground-truth model:
//! - **Track 1 (`compute_gain_map_from_luma`)**: Decoded 1:1 embedded official luma JPEG `L`
//!   (plain C-group or 5-byte unmasked D/F-group) mapped through `profile::log_gain` with a
//!   `C¹`-smooth specular shoulder `+0.35 * (l - 141/255)^2` for `L > 141` (`GainMapMax =
//!   1.943416 EV`, `OffsetSDR = OffsetHDR = 0.0001`).
//! - **Track 2 (`compute_gain_map`)**: No embedded luma (A/B live & E portrait) using the
//!   scene-calibrated 1D linear-luminance gain curve `G(Y_lin) = base_gain + gain_slope * Y_lin`
//!   (clamped to `[1.0, max_gain]`) with sub-LSB Jiménez Interleaved Gradient Noise (`±0.35 LSB`)
//!   dithering to prevent 8-bit banding on smooth skies.

use super::parse::UltraHdrParams;
use crate::engine::hdr::honor::profile;
use crate::engine::{Gray, Rgba};
use crate::{fail, Result};

const MAX_DIM: usize = 16384;
/// Normalized luma threshold (`141 / 255`) above which the `C¹` highlight shoulder begins.
pub const TRACK1_SHOULDER_START: f64 = profile::MAX_CODE as f64 / 255.0;
/// Quadratic shoulder coefficient for `L > 141` verified against Honor official night exports.
pub const TRACK1_SHOULDER_K: f64 = 0.35;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GainMapStats {
    pub source_width: usize,
    pub source_height: usize,
    pub gm_width: usize,
    pub gm_height: usize,
    pub mean_byte: f64,
    pub max_byte: u8,
    pub active_pct: f64,
}

#[inline]
fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Jiménez Interleaved Gradient Noise in `[-0.5, 0.5]` for banding-free 8-bit quantization.
#[inline]
pub(crate) fn interleaved_gradient_noise(x: usize, y: usize) -> f64 {
    let v = 0.067_110_56_f64 * (x as f64) + 0.005_837_15_f64 * (y as f64);
    let f1 = v - v.floor();
    let f2 = 52.982_918_f64 * f1;
    (f2 - f2.floor()) - 0.5
}

/// Track 1 log2 gain curve from normalized embedded luma `l = L / 255` and sRGB luma `y = Y / 255`.
///
/// - For `L <= 141` (`l <= 141/255`), this is bit-identical to `profile::log_gain`.
/// - For `L > 141`, adds a `C¹`-continuous quadratic shoulder `+0.35 * (l - 141/255)^2`
///   clamped to `[0.0, profile::STOPS]`.
#[inline]
pub fn track1_log_gain(luma_norm: f64, srgb_luma_norm: f64) -> f64 {
    let mut ev = profile::log_gain(luma_norm, srgb_luma_norm);
    if luma_norm > TRACK1_SHOULDER_START {
        let d = luma_norm - TRACK1_SHOULDER_START;
        ev += TRACK1_SHOULDER_K * d * d;
    }
    ev.clamp(0.0, profile::STOPS)
}

/// Track 2 linear gain `G(Y_lin) = base_gain + gain_slope * Y_lin` clamped to `[1.0, max_gain]`.
#[inline]
pub fn track2_linear_gain(y_lin: f64, base_gain: f64, gain_slope: f64, max_gain: f64) -> f64 {
    let y = y_lin.clamp(0.0, 1.0);
    (base_gain + gain_slope * y).clamp(1.0, max_gain)
}

fn validate_rgba_grid(
    rgba: &Rgba,
    scale_div: usize,
) -> Result<(usize, usize, usize, usize, usize)> {
    if scale_div == 0 {
        return fail("Gain Map 降采样因子必须 >= 1");
    }
    let full_w = rgba.width;
    let full_h = rgba.height;
    if full_w == 0 || full_h == 0 || full_w > MAX_DIM || full_h > MAX_DIM {
        return fail("主图解码尺寸无效");
    }
    let min_stride = full_w
        .checked_mul(4)
        .ok_or_else(|| crate::Error::new("主图行跨度溢出"))?;
    let need_bytes = rgba
        .stride
        .checked_mul(full_h)
        .ok_or_else(|| crate::Error::new("主图像素缓冲区溢出"))?;
    if rgba.stride < min_stride || rgba.pixels.len() < need_bytes {
        return fail("主图 sRGB 像素缓冲区被截断");
    }
    let gm_w = (full_w / scale_div).max(1);
    let gm_h = (full_h / scale_div).max(1);
    let total_px = gm_w
        .checked_mul(gm_h)
        .ok_or_else(|| crate::Error::new("Gain Map 尺寸溢出"))?;
    Ok((full_w, full_h, gm_w, gm_h, total_px))
}

/// Track 1: Compute the 1-channel 8-bit Gain Map from Honor's decoded 1:1 embedded luma JPEG `L`
/// and unrotated sRGB primary pixels `rgba`.
///
/// Default `scale_div` is `1` (1:1 full resolution matching the coded primary grid).
pub fn compute_gain_map_from_luma(
    luma: &Gray,
    rgba: &Rgba,
    params: &UltraHdrParams,
    scale_div: usize,
) -> Result<(Gray, GainMapStats)> {
    let (full_w, full_h, gm_w, gm_h, total_px) = validate_rgba_grid(rgba, scale_div)?;
    if (luma.width, luma.height) != (full_w, full_h) {
        return fail("内嵌亮度图尺寸与主图编码网格不一致");
    }
    let luma_need = luma
        .stride
        .checked_mul(full_h)
        .ok_or_else(|| crate::Error::new("内嵌亮度图缓冲区溢出"))?;
    if luma.stride < full_w || luma.pixels.len() < luma_need {
        return fail("内嵌亮度图像素缓冲区被截断");
    }
    let max_ev = params.gain_map_max_log2;
    if !max_ev.is_finite() || max_ev <= 1e-6 {
        return fail("Gain Map 增益参数无效");
    }

    let mut gm_gray = vec![0u8; total_px];
    let mut sum_g: u64 = 0;
    let mut max_g: u8 = 0;
    let mut non_zero: usize = 0;

    for gy in 0..gm_h {
        let out_row = gy * gm_w;
        if scale_div == 1 {
            let srgb_row = &rgba.pixels[gy * rgba.stride..gy * rgba.stride + full_w * 4];
            let luma_row = &luma.pixels[gy * luma.stride..gy * luma.stride + full_w];
            for gx in 0..gm_w {
                let off = gx * 4;
                let y_srgb = 0.2126 * f64::from(srgb_row[off])
                    + 0.7152 * f64::from(srgb_row[off + 1])
                    + 0.0722 * f64::from(srgb_row[off + 2]);
                let ev = track1_log_gain(f64::from(luma_row[gx]) / 255.0, y_srgb / 255.0);
                let q = ((ev / max_ev) * 255.0).round().clamp(0.0, 255.0) as u8;
                gm_gray[out_row + gx] = q;
                sum_g += u64::from(q);
                if q > max_g {
                    max_g = q;
                }
                if q > 0 {
                    non_zero += 1;
                }
            }
        } else {
            let y0 = (gy * full_h) / gm_h;
            let y1 = (((gy + 1) * full_h) / gm_h).min(full_h);
            for gx in 0..gm_w {
                let x0 = (gx * full_w) / gm_w;
                let x1 = (((gx + 1) * full_w) / gm_w).min(full_w);
                let cnt = ((y1 - y0) * (x1 - x0)) as f64;
                let mut l_sum = 0u32;
                let mut y_sum = 0.0f64;
                for y in y0..y1 {
                    let srgb_row = &rgba.pixels[y * rgba.stride + x0 * 4..y * rgba.stride + x1 * 4];
                    let luma_row = &luma.pixels[y * luma.stride + x0..y * luma.stride + x1];
                    for (px, &lv) in srgb_row.as_chunks::<4>().0.iter().zip(luma_row.iter()) {
                        l_sum += u32::from(lv);
                        y_sum += 0.2126 * f64::from(px[0])
                            + 0.7152 * f64::from(px[1])
                            + 0.0722 * f64::from(px[2]);
                    }
                }
                let ev = track1_log_gain(f64::from(l_sum) / (cnt * 255.0), y_sum / (cnt * 255.0));
                let q = ((ev / max_ev) * 255.0).round().clamp(0.0, 255.0) as u8;
                gm_gray[out_row + gx] = q;
                sum_g += u64::from(q);
                if q > max_g {
                    max_g = q;
                }
                if q > 0 {
                    non_zero += 1;
                }
            }
        }
    }

    let stats = GainMapStats {
        source_width: full_w,
        source_height: full_h,
        gm_width: gm_w,
        gm_height: gm_h,
        mean_byte: sum_g as f64 / total_px as f64,
        max_byte: max_g,
        active_pct: 100.0 * non_zero as f64 / total_px as f64,
    };

    Ok((
        Gray {
            width: gm_w,
            height: gm_h,
            stride: gm_w,
            pixels: gm_gray,
        },
        stats,
    ))
}

/// Track 2: Compute the 1-channel 8-bit Gain Map from unrotated sRGB RGBA pixels using the
/// calibrated 1D luminance curve `G(Y_lin) = base_gain + gain_slope * Y_lin` (clamped to
/// `[1.0, max_gain]`) with sub-LSB Jiménez IGN dithering (`±0.35 LSB`).
///
/// Default `scale_div` is `1` (1:1 full resolution matching the coded primary grid).
pub fn compute_gain_map(
    rgba: &Rgba,
    _lut256: &[u32; 256],
    params: &UltraHdrParams,
    scale_div: usize,
) -> Result<(Gray, GainMapStats)> {
    let (full_w, full_h, gm_w, gm_h, total_px) = validate_rgba_grid(rgba, scale_div)?;

    let base_gain = params.base_gain_linear;
    let gain_slope = params.gain_slope_linear;
    let max_gain = params.max_content_boost_linear;
    let max_ev = params.gain_map_max_log2;
    if !base_gain.is_finite()
        || !gain_slope.is_finite()
        || !max_gain.is_finite()
        || !max_ev.is_finite()
        || base_gain < 1.0
        || gain_slope < 0.0
        || max_gain <= 1.0
        || max_ev <= 1e-6
    {
        return fail("Gain Map 增益参数无效");
    }

    let mut srgb_lut = [0.0f64; 256];
    for (i, slot) in srgb_lut.iter_mut().enumerate() {
        *slot = srgb_to_linear(i as f64 / 255.0);
    }

    let mut gm_gray = vec![0u8; total_px];
    let inv_max_ev = 1.0 / max_ev;
    let mut sum_g: u64 = 0;
    let mut max_g: u8 = 0;
    let mut non_zero: usize = 0;

    for gy in 0..gm_h {
        let out_row = gy * gm_w;
        if scale_div == 1 {
            let src_row = &rgba.pixels[gy * rgba.stride..gy * rgba.stride + full_w * 4];
            for gx in 0..gm_w {
                let off = gx * 4;
                let y_lin = 0.2126 * srgb_lut[src_row[off] as usize]
                    + 0.7152 * srgb_lut[src_row[off + 1] as usize]
                    + 0.0722 * srgb_lut[src_row[off + 2] as usize];
                let g = track2_linear_gain(y_lin, base_gain, gain_slope, max_gain);
                let u = (g.log2() * inv_max_ev).clamp(0.0, 1.0);
                let dither = 0.70 * interleaved_gradient_noise(gx, gy);
                let q = (u * 255.0 + dither).round().clamp(0.0, 255.0) as u8;
                gm_gray[out_row + gx] = q;
                sum_g += u64::from(q);
                if q > max_g {
                    max_g = q;
                }
                if q > 0 {
                    non_zero += 1;
                }
            }
        } else {
            let y0 = (gy * full_h) / gm_h;
            let y1 = (((gy + 1) * full_h) / gm_h).min(full_h);
            for gx in 0..gm_w {
                let x0 = (gx * full_w) / gm_w;
                let x1 = (((gx + 1) * full_w) / gm_w).min(full_w);
                let inv_cnt = 1.0 / ((y1 - y0) * (x1 - x0)) as f64;
                let mut y_sum = 0.0f64;
                for y in y0..y1 {
                    let row = &rgba.pixels[y * rgba.stride + x0 * 4..y * rgba.stride + x1 * 4];
                    for px in row.as_chunks::<4>().0 {
                        y_sum += 0.2126 * srgb_lut[px[0] as usize]
                            + 0.7152 * srgb_lut[px[1] as usize]
                            + 0.0722 * srgb_lut[px[2] as usize];
                    }
                }
                let g = track2_linear_gain(y_sum * inv_cnt, base_gain, gain_slope, max_gain);
                let u = (g.log2() * inv_max_ev).clamp(0.0, 1.0);
                let dither = 0.70 * interleaved_gradient_noise(gx, gy);
                let q = (u * 255.0 + dither).round().clamp(0.0, 255.0) as u8;
                gm_gray[out_row + gx] = q;
                sum_g += u64::from(q);
                if q > max_g {
                    max_g = q;
                }
                if q > 0 {
                    non_zero += 1;
                }
            }
        }
    }

    let stats = GainMapStats {
        source_width: full_w,
        source_height: full_h,
        gm_width: gm_w,
        gm_height: gm_h,
        mean_byte: sum_g as f64 / total_px as f64,
        max_byte: max_g,
        active_pct: 100.0 * non_zero as f64 / total_px as f64,
    };

    Ok((
        Gray {
            width: gm_w,
            height: gm_h,
            stride: gm_w,
            pixels: gm_gray,
        },
        stats,
    ))
}
