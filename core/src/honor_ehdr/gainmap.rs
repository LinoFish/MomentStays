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
/// Number of intervals in the Track 2 linear-interpolation LUT (`Y_lin -> u * 255.0`).
/// 4096 intervals keep piecewise-linear interpolation error well below `1e-4` LSB.
const TRACK2_LUT_STEPS: usize = 4096;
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

/// Jiménez Interleaved Gradient Noise in `[-0.5, 0.5]` for banding-free 8-bit quantization,
/// with the row term `0.005_837_15 * y` precomputed outside the inner pixel loop.
#[inline]
fn interleaved_gradient_noise_row(x: usize, row_term: f64) -> f64 {
    let v = 0.067_110_56_f64 * (x as f64) + row_term;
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

    let [c0, c1, c2, c3] = profile::COEFFICIENTS;
    let mut luma_ev_lut = [0.0f64; 256];
    for (i, slot) in luma_ev_lut.iter_mut().enumerate() {
        let l = i as f64 / 255.0;
        let mut ev = c0 + c1 * l + c2 * l * l;
        if l > TRACK1_SHOULDER_START {
            let d = l - TRACK1_SHOULDER_START;
            ev += TRACK1_SHOULDER_K * d * d;
        }
        *slot = ev;
    }
    let inv_255 = 1.0 / 255.0;
    let c3_r = (c3 * inv_255) * 0.2126;
    let c3_g = (c3 * inv_255) * 0.7152;
    let c3_b = (c3 * inv_255) * 0.0722;
    let scale_255 = 255.0 / max_ev;

    let mut gm_gray = vec![0u8; total_px];
    let mut sum_g: u64 = 0;
    let mut max_g: u8 = 0;
    let mut non_zero: usize = 0;

    for gy in 0..gm_h {
        let out_row = &mut gm_gray[gy * gm_w..(gy + 1) * gm_w];
        if scale_div == 1 {
            let srgb_row = &rgba.pixels[gy * rgba.stride..gy * rgba.stride + full_w * 4];
            let luma_row = &luma.pixels[gy * luma.stride..gy * luma.stride + full_w];
            for ((px, &lv), dst) in srgb_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(luma_row.iter())
                .zip(out_row.iter_mut())
            {
                let ev = (luma_ev_lut[lv as usize]
                    + c3_r * f64::from(px[0])
                    + c3_g * f64::from(px[1])
                    + c3_b * f64::from(px[2]))
                .clamp(0.0, profile::STOPS);
                let q = (ev * scale_255).round().clamp(0.0, 255.0) as u8;
                *dst = q;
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
            for (gx, dst) in out_row.iter_mut().enumerate() {
                let x0 = (gx * full_w) / gm_w;
                let x1 = (((gx + 1) * full_w) / gm_w).min(full_w);
                let inv_cnt_255 = inv_255 / ((y1 - y0) * (x1 - x0)) as f64;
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
                let ev = track1_log_gain(f64::from(l_sum) * inv_cnt_255, y_sum * inv_cnt_255);
                let q = (ev * scale_255).round().clamp(0.0, 255.0) as u8;
                *dst = q;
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

    let mut srgb_r = [0.0f64; 256];
    let mut srgb_g = [0.0f64; 256];
    let mut srgb_b = [0.0f64; 256];
    for i in 0..256 {
        let lin = srgb_to_linear(i as f64 / 255.0);
        srgb_r[i] = 0.2126 * lin;
        srgb_g[i] = 0.7152 * lin;
        srgb_b[i] = 0.0722 * lin;
    }

    // Precompute 4096-interval linear-interpolation LUT mapping `Y_lin in [0, 1]`
    // directly to `u * 255.0 = (log2(G(Y_lin)) / max_ev).clamp(0, 1) * 255.0`.
    let scale_255 = 255.0 / max_ev;
    let inv_steps = 1.0 / (TRACK2_LUT_STEPS as f64);
    let mut gain_lut = [0.0f64; TRACK2_LUT_STEPS + 1];
    for (i, slot) in gain_lut.iter_mut().enumerate() {
        let y = (i as f64) * inv_steps;
        let g = track2_linear_gain(y, base_gain, gain_slope, max_gain);
        *slot = (g.log2() * scale_255).clamp(0.0, 255.0);
    }

    #[inline]
    fn lookup_u255(gain_lut: &[f64; TRACK2_LUT_STEPS + 1], y_lin: f64) -> f64 {
        let scaled = y_lin.clamp(0.0, 1.0) * (TRACK2_LUT_STEPS as f64);
        let idx = (scaled as usize).min(TRACK2_LUT_STEPS - 1);
        let frac = scaled - (idx as f64);
        gain_lut[idx] + frac * (gain_lut[idx + 1] - gain_lut[idx])
    }

    let mut gm_gray = vec![0u8; total_px];
    let mut sum_g: u64 = 0;
    let mut max_g: u8 = 0;
    let mut non_zero: usize = 0;

    for gy in 0..gm_h {
        let out_row = &mut gm_gray[gy * gm_w..(gy + 1) * gm_w];
        let row_ign = 0.005_837_15_f64 * (gy as f64);
        if scale_div == 1 {
            let src_row = &rgba.pixels[gy * rgba.stride..gy * rgba.stride + full_w * 4];
            for (gx, (px, dst)) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(out_row.iter_mut())
                .enumerate()
            {
                let y_lin =
                    srgb_r[px[0] as usize] + srgb_g[px[1] as usize] + srgb_b[px[2] as usize];
                let u255 = lookup_u255(&gain_lut, y_lin);
                let dither = 0.70 * interleaved_gradient_noise_row(gx, row_ign);
                let q = (u255 + dither).round().clamp(0.0, 255.0) as u8;
                *dst = q;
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
            for (gx, dst) in out_row.iter_mut().enumerate() {
                let x0 = (gx * full_w) / gm_w;
                let x1 = (((gx + 1) * full_w) / gm_w).min(full_w);
                let inv_cnt = 1.0 / ((y1 - y0) * (x1 - x0)) as f64;
                let mut y_sum = 0.0f64;
                for y in y0..y1 {
                    let row = &rgba.pixels[y * rgba.stride + x0 * 4..y * rgba.stride + x1 * 4];
                    for px in row.as_chunks::<4>().0 {
                        y_sum += srgb_r[px[0] as usize]
                            + srgb_g[px[1] as usize]
                            + srgb_b[px[2] as usize];
                    }
                }
                let u255 = lookup_u255(&gain_lut, y_sum * inv_cnt);
                let dither = 0.70 * interleaved_gradient_noise_row(gx, row_ign);
                let q = (u255 + dither).round().clamp(0.0, 255.0) as u8;
                *dst = q;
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
