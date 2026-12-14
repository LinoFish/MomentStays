//! Cross-platform Honor proprietary EHDR -> Universal Ultra HDR (v1.1 + ISO/IEC
//! 21496-1 + CIPA DC-007 MPF) converter.
//!
//! Architecture mirrors `crate::oppo_uhdr`:
//! - `parse`: JPEG structure, multi-entry `HiHonor_ExtInfo` reverse TLV,
//!   `HiHonor_EhdrEn` 128-byte control block, `APP7 @332` ADRC, `APP9 Tag 0x3a`
//!   LUT2/CCM (with safe fallback), EXIF orientation, and live MP4 detection.
//! - `gainmap`: Pure-Rust 1:1 full-resolution Gain Map reconstruction (blue-sky
//!   chromatic protection, analytic Inverse-Reinhard + linear LUT2, 5x5
//!   edge-gated local micro-contrast, and sub-LSB IGN dithering).
//! - `container`: EXIF `IFD1` thumbnail stripping, ITU-T T.81 frame-table
//!   reordering (`DQT -> SOF0 -> DHT -> DRI -> SOS`), `<?xpacket?>` XMP,
//!   61-byte ISO 21496-1 metadata, CIPA DC-007 MPF (`0xB002` offset strictly
//!   `50`), lossless primary bitstream reassembly, and independent validation.
//!
//! Pixel decode (`decode_srgb_jpeg`), grayscale JPEG encode (`encode_gray_jpeg`),
//! and sRGB ICC (`srgb_icc`) go exclusively through `crate::engine::Native`.

pub mod container;
pub mod gainmap;
pub mod parse;

pub use container::{
    assemble_ultrahdr_jpeg, generate_iso21496_primary_payload, generate_iso21496_secondary_payload,
    generate_mpf_payload, generate_primary_xmp, generate_secondary_xmp,
    package_secondary_gainmap_jpeg, reorder_frame_tables, strip_exif_thumbnail, validate_ultrahdr,
    Iso21496Decoded, ValidationReport, MPF_ENTRY_TIFF_OFFSET,
};
pub use gainmap::{
    compute_gain_map, compute_gain_map_from_luma, track1_log_gain, track2_linear_gain,
    GainMapStats, TRACK1_SHOULDER_K, TRACK1_SHOULDER_START,
};
pub use parse::{
    compute_ultrahdr_params, locate_live_mp4, parse_hihonor_extinfo, parse_honor_ehdr,
    parse_jpeg_structure, parse_mp4_boxes, read_exif_orientation, unmask_obfuscated_luma_jpeg,
    AdrcSource, EhdrControlBlock, EhdrMetadata, EmbeddedLumaLocation, ExtInfoEntry, ExtInfoOutcome,
    GainMapTrack, JpegSegment, LiveMp4Location, Mp4BoxInfo, ParsedJpeg, UltraHdrParams,
    CALIBRATED_OFFSET, EHDREN_TAG, EHDR_CALIBRATION_MAGIC, EHDR_CALIBRATION_PREFIX,
    EXTINFO_ENTRY_SIZE, EXTINFO_MAGIC, TRACK1_STOPS, TRACK2_LIVE_BASE_GAIN, TRACK2_LIVE_GAIN_SLOPE,
    TRACK2_LIVE_MAX_GAIN, TRACK2_PORTRAIT_ADRC_FALLBACK_THRESHOLD,
    TRACK2_PORTRAIT_LOWLIGHT_BASE_GAIN, TRACK2_PORTRAIT_LOWLIGHT_GAIN_SLOPE,
    TRACK2_PORTRAIT_LOWLIGHT_MAX_GAIN, TRACK2_PORTRAIT_RESTRAINED_BASE_GAIN,
    TRACK2_PORTRAIT_RESTRAINED_GAIN_SLOPE, TRACK2_PORTRAIT_RESTRAINED_MAX_GAIN,
};

use crate::engine::Native;
use crate::{fail, fail_as, jpeg, ErrorKind, Result};
use serde_json::{json, Value};

pub const PROFILE: &str = "honor-ehdr-dual-track-v1";
pub const DEFAULT_QUALITY: f64 = 0.92;
pub const DEFAULT_SCALE_DIV: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    /// Gain Map JPEG compression quality in `(0.0, 1.0]` (default: `0.92`).
    pub quality: f64,
    /// Gain Map resolution divisor `>= 1` (default: `1` for 1:1 full resolution).
    pub scale_div: usize,
    /// Refuse conversion instead of falling back when `APP7 @332` or `APP9 Tag 0x3a` is missing.
    pub strict_isp: bool,
    /// Preserve embedded Honor live MP4 as a 3-part MotionPhoto + Ultra HDR container.
    pub preserve_motion_photo: bool,
    /// Presentation timestamp (µs) written into `GCamera:MotionPhotoPresentationTimestampUs`
    /// when `preserve_motion_photo` is true (default: `-1`).
    pub motion_photo_timestamp_us: i64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            quality: DEFAULT_QUALITY,
            scale_div: DEFAULT_SCALE_DIV,
            strict_isp: false,
            preserve_motion_photo: false,
            motion_photo_timestamp_us: -1,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ConversionOutput {
    pub bytes: Vec<u8>,
    pub metadata: EhdrMetadata,
    pub params: UltraHdrParams,
    pub gainmap_stats: GainMapStats,
    pub secondary_jpeg_bytes: usize,
    pub validation: ValidationReport,
    pub warnings: Vec<String>,
    pub motion_photo_preserved: bool,
}

/// Read and decode Honor EHDR metadata using default non-strict ISP fallback options.
/// Returns `Ok(None)` when the JPEG does not contain enabled Honor EHDR metadata.
pub fn read(data: &[u8]) -> Result<Option<EhdrMetadata>> {
    parse_honor_ehdr(data, false)
}

/// Read and decode Honor EHDR metadata with explicit `Options`.
pub fn read_with_options(data: &[u8], options: &Options) -> Result<Option<EhdrMetadata>> {
    parse_honor_ehdr(data, options.strict_isp)
}

/// Returns whether a parsed `EhdrMetadata` carries calibrated Honor EHDR evidence
/// (matching calibration magic `0x1E322CD6` or explicit `APP7 @332` / `APP9 Tag 0x3a`
/// ISP records) suitable for automatic `engine::hdr` conversion when `legacy_hdr = true`.
pub fn has_calibrated_evidence(meta: &EhdrMetadata) -> bool {
    meta.ehdr.enabled
        && (meta.embedded_luma.is_some()
            || meta.ehdr.calibration_magic == EHDR_CALIBRATION_MAGIC
            || (meta.ehdr.calibration_magic >> 16) as u16 == EHDR_CALIBRATION_PREFIX
            || meta.app7_adrc_source == AdrcSource::App7Float32
            || meta.app9_tag3a_present)
}

/// Metadata-only admission check for Honor ISP-based EHDR conversion (no pixel decode).
pub fn preflight(data: &[u8]) -> Result<()> {
    let Some(meta) = parse_honor_ehdr(data, false)? else {
        return fail_as(
            ErrorKind::Unsupported,
            "荣耀 EHDR 转换未执行：未找到已启用的 HiHonor_EhdrEn 元数据",
        );
    };
    if !has_calibrated_evidence(&meta) {
        return fail_as(
            ErrorKind::Unsupported,
            "荣耀 EHDR 转换未执行：缺少有效校准魔数或 APP7/APP9 ISP 参数",
        );
    }
    if jpeg::image_ranges(&data[..meta.primary_jpeg_bytes])?.len() != 1 {
        return fail_as(
            ErrorKind::Unsupported,
            "荣耀 EHDR 转换未执行：主图已存在辅助图，不叠加第二组增益图",
        );
    }
    Ok(())
}

/// Convert a Honor EHDR JPEG (static or live) to a universal Ultra HDR JPEG
/// using default options (`scale_div = 1`, `quality = 0.92`, non-strict ISP fallback).
pub fn convert(native: &dyn Native, data: &[u8]) -> Result<ConversionOutput> {
    convert_with_options(native, data, &Options::default())
}

/// Convert a Honor EHDR JPEG to universal Ultra HDR with explicit `Options`.
pub fn convert_with_options(
    native: &dyn Native,
    data: &[u8],
    options: &Options,
) -> Result<ConversionOutput> {
    if !options.quality.is_finite() || options.quality <= 0.0 || options.quality > 1.0 {
        return fail_as(
            ErrorKind::InvalidArgument,
            "Gain Map JPEG 质量必须在 (0, 1] 之间",
        );
    }
    if options.scale_div == 0 {
        return fail_as(ErrorKind::InvalidArgument, "Gain Map scale_div 必须 >= 1");
    }

    let Some(meta) = parse_honor_ehdr(data, options.strict_isp)? else {
        return fail_as(
            ErrorKind::Unsupported,
            "未找到已启用的荣耀私有 EHDR 元数据（HiHonor_ExtInfo / HiHonor_EhdrEn）",
        );
    };

    let pure_primary = &data[..meta.primary_jpeg_bytes];
    if jpeg::image_ranges(pure_primary)?.len() != 1 {
        return fail_as(
            ErrorKind::Unsupported,
            "原图已包含辅助图像（MPF），不对其叠加荣耀 EHDR 增益图",
        );
    }

    let params = compute_ultrahdr_params(&meta);
    let mut warnings = meta.warnings.clone();

    let Some(rgba) = native.decode_srgb_jpeg(pure_primary)? else {
        return fail("无法将荣耀主图解码为 8-bit sRGB 像素");
    };
    if (rgba.width, rgba.height) != (meta.width, meta.height) {
        return fail(format!(
            "主图解码尺寸 ({}x{}) 与 SOF 编码网格 ({}x{}) 不一致",
            rgba.width, rgba.height, meta.width, meta.height
        ));
    }

    let (gm_gray, gainmap_stats) = if let Some(ref luma_loc) = meta.embedded_luma {
        let luma_jpeg = unmask_obfuscated_luma_jpeg(&data[luma_loc.range.clone()])?;
        let Some(luma_img) = native.decode_gray_jpeg(&luma_jpeg)? else {
            return fail("无法将荣耀内嵌亮度图解码为 8-bit 灰阶像素");
        };
        if (luma_img.width, luma_img.height) != (meta.width, meta.height) {
            return fail(format!(
                "内嵌亮度图解码尺寸 ({}x{}) 与主图编码网格 ({}x{}) 不一致",
                luma_img.width, luma_img.height, meta.width, meta.height
            ));
        }
        compute_gain_map_from_luma(&luma_img, &rgba, &params, options.scale_div)?
    } else {
        compute_gain_map(&rgba, &meta.lut256, &params, options.scale_div)?
    };
    drop(rgba);

    let raw_gm_jpeg = native.encode_gray_jpeg(&gm_gray, options.quality)?;
    let secondary_jpeg = package_secondary_gainmap_jpeg(&raw_gm_jpeg, &params)?;
    let icc_bytes = native.srgb_icc()?;

    let motion_photo_bytes: Option<&[u8]> = if options.preserve_motion_photo {
        match &meta.live_mp4 {
            Some(mp4) if mp4.clean_len > 0 => Some(&data[mp4.start..mp4.start + mp4.clean_len]),
            _ => {
                warnings.push("已请求保留动态照片，但源文件不含内嵌 MP4".into());
                None
            }
        }
    } else {
        None
    };

    let uhdr_bytes = assemble_ultrahdr_jpeg(
        data,
        &meta,
        &secondary_jpeg,
        &icc_bytes,
        motion_photo_bytes,
        options.motion_photo_timestamp_us,
    )?;

    let validation = validate_ultrahdr(
        &uhdr_bytes,
        motion_photo_bytes.is_some(),
        meta.exif_orientation,
        options.scale_div,
    )?;

    if native.image_decodes(&uhdr_bytes) == Some(false) {
        return fail_as(
            ErrorKind::VerifyFailed,
            "生成的 Ultra HDR 图像无法通过原生解码校验",
        );
    }
    if jpeg::image_ranges(&uhdr_bytes)?.len() != 2 {
        return fail_as(
            ErrorKind::VerifyFailed,
            "生成的 Ultra HDR MPF 图像数量校验失败",
        );
    }

    Ok(ConversionOutput {
        bytes: uhdr_bytes,
        metadata: meta,
        params,
        gainmap_stats,
        secondary_jpeg_bytes: secondary_jpeg.len(),
        validation,
        warnings,
        motion_photo_preserved: motion_photo_bytes.is_some(),
    })
}

/// Build a structured HDR report entry compatible with `engine::hdr`.
pub fn report(output: &ConversionOutput) -> Value {
    json!({
        "input": "honor-private-ehdr",
        "output": "ultra-hdr+iso",
        "status": "converted-experimental",
        "profile": PROFILE,
        "track": output.params.track.as_str(),
        "base_gain": output.params.base_gain_linear,
        "gain_slope": output.params.gain_slope_linear,
        "max_content_boost": output.params.max_content_boost_linear,
        "stops": output.params.gain_map_max_log2,
        "offset_sdr": output.params.offset_sdr,
        "offset_hdr": output.params.offset_hdr,
        "embedded_luma": output.metadata.embedded_luma.is_some(),
        "embedded_luma_obfuscated": output
            .metadata
            .embedded_luma
            .as_ref()
            .is_some_and(|l| l.obfuscated),
        "adrc_gain": output.metadata.app7_adrc_gain,
        "adrc_source": output.metadata.app7_adrc_source.as_str(),
        "app9_tag3a_present": output.metadata.app9_tag3a_present,
        "gain_dimensions": [output.gainmap_stats.gm_width, output.gainmap_stats.gm_height],
        "primary_reencoded": false,
        "private_tail_preserved": false,
        "reason": "荣耀私有 EHDR 已按双轨真值模型重建为通用 Ultra HDR + ISO 21496-1 增益图；主图编码无损保留，原私有尾块仅保留在来源文件中"
    })
}
