//! Honor proprietary EHDR binary parser: JPEG framing, `HiHonor_ExtInfo`
//! multi-entry reverse TLV directory, `HiHonor_EhdrEn` 128-byte control block,
//! `APP7 @332` float32 ADRC gain, `APP9 Tag 0x3a` DRC LUT2/CCM, EXIF
//! orientation, and embedded live MP4 detection.

use crate::tiff::{self, Tiff};
use crate::{fail, fail_as, ErrorKind, Result};
use std::ops::Range;

pub const EXTINFO_MAGIC: &[u8; 20] = b"HiHonor_ExtInfo\0\0\0\0\0";
pub const EHDREN_TAG: &[u8; 20] = b"HiHonor_EhdrEn\0\0\0\0\0\0";
pub const EXTINFO_ENTRY_SIZE: usize = 29;
pub const EHDR_CALIBRATION_MAGIC: u32 = 0x1E32_2CD6;
pub const EHDR_CALIBRATION_PREFIX: u16 = 0x1E32;
pub const MAX_EXTINFO_ENTRIES: usize = 64;
pub const CALIBRATED_OFFSET: f64 = 0.0001;
pub const TRACK1_STOPS: f64 = crate::engine::hdr::honor::profile::STOPS;
pub const TRACK2_LIVE_BASE_GAIN: f64 = 1.267;
pub const TRACK2_LIVE_GAIN_SLOPE: f64 = 0.233;
pub const TRACK2_LIVE_MAX_GAIN: f64 = 1.50;
pub const TRACK2_PORTRAIT_RESTRAINED_BASE_GAIN: f64 = 1.138;
pub const TRACK2_PORTRAIT_RESTRAINED_GAIN_SLOPE: f64 = 0.158;
pub const TRACK2_PORTRAIT_RESTRAINED_MAX_GAIN: f64 = 1.30;
pub const TRACK2_PORTRAIT_LOWLIGHT_BASE_GAIN: f64 = 1.170;
pub const TRACK2_PORTRAIT_LOWLIGHT_GAIN_SLOPE: f64 = 0.300;
pub const TRACK2_PORTRAIT_LOWLIGHT_MAX_GAIN: f64 = 1.50;
pub const TRACK2_PORTRAIT_ADRC_FALLBACK_THRESHOLD: f64 = 3.5;
const MAX_EXTINFO_JSON_LEN: usize = 4096;
const ADRC_MIN: f64 = 0.9;
const ADRC_MAX: f64 = 32.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JpegSegment {
    pub marker: u8,
    pub offset: usize,
    pub payload: Range<usize>,
}

impl JpegSegment {
    pub fn payload<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        &data[self.payload.clone()]
    }
}

#[derive(Clone, Debug)]
pub struct ParsedJpeg {
    pub segments: Vec<JpegSegment>,
    pub sos_offset: usize,
    pub eoi_end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mp4BoxInfo {
    pub kind: [u8; 4],
    pub offset: usize,
    pub size: usize,
}

impl Mp4BoxInfo {
    pub fn kind_str(&self) -> String {
        String::from_utf8_lossy(&self.kind).into_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveMp4Location {
    /// Byte offset relative to the start of the whole input buffer.
    pub start: usize,
    /// Clean ISO BMFF length (excluding Honor's 60-byte `LIVE_` footer).
    pub clean_len: usize,
    pub boxes: Vec<Mp4BoxInfo>,
    pub footer: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtInfoEntry {
    pub tag_name: String,
    pub payload_size: u32,
    pub entry_offset: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddedLumaLocation {
    /// Byte range inside the input buffer containing the embedded 1:1 grayscale luma JPEG
    /// (either standard `FF D8..FF D9` or Honor 5-marker obfuscated `FF 67..FF 76`).
    pub range: Range<usize>,
    pub obfuscated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GainMapTrack {
    /// Track 1: 1:1 embedded official luma JPEG (plain C-group or 5-byte obfuscated D/F-group).
    EmbeddedLuma,
    /// Track 2 (standard / live photo): scene-invariant 1D luminance curve.
    ToneCurveLive,
    /// Track 2 (portrait `scene:"POR"` / `word[10] >> 16 == 3`): restrained portrait 1D curve.
    ToneCurvePortrait,
}

impl GainMapTrack {
    pub fn as_str(self) -> &'static str {
        match self {
            GainMapTrack::EmbeddedLuma => "embedded-luma",
            GainMapTrack::ToneCurveLive => "tone-curve-live",
            GainMapTrack::ToneCurvePortrait => "tone-curve-portrait",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EhdrControlBlock {
    pub ext_trailer_bytes: usize,
    pub extinfo_json: Option<String>,
    pub entry_count: u32,
    pub entries: Vec<ExtInfoEntry>,
    pub tag_name: String,
    pub entry_offset: u32,
    pub payload_size: u32,
    pub version: u32,
    pub mode_flags: u32,
    pub enabled: bool,
    pub camera_id: [u8; 2],
    pub zoom_x100: u16,
    pub analog_gain_x100: u32,
    pub exposure_10us: u32,
    pub digital_gain_x100: u32,
    pub calibration_magic: u32,
    pub lux_index: u32,
    pub ehdr_weight: u32,
    /// `EhdrEn` word[10] at byte offset 40 (`>> 16 == 3` in Honor Portrait mode).
    pub scene_word: u32,
    pub adrc_x1000: u32,
    /// Relative byte range of an embedded luma block inside `ext_region` (before `EhdrEn`), if any.
    pub(crate) luma_rel_range: Option<Range<usize>>,
}

impl EhdrControlBlock {
    pub fn adrc_ratio_quantized(&self) -> f64 {
        f64::from(self.adrc_x1000) / 1000.0
    }

    /// Returns whether Honor flagged this shot as Portrait mode (`scene:"POR"` in
    /// `HiHonor_ExtInfo` JSON or `word[10] >> 16 == 3`).
    pub fn is_portrait(&self) -> bool {
        if (self.scene_word >> 16) == 3 {
            return true;
        }
        self.extinfo_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
            .and_then(|v| v.get("scene").and_then(|s| s.as_str()).map(|s| s == "POR"))
            .unwrap_or(false)
    }
    /// Returns whether Honor Portrait mode selected the restrained `1.30x` (`0.378512 EV`)
    /// profile rather than the dark-scene `1.50x` (`0.584963 EV`) profile.
    ///
    /// Verified against all official Portrait ground-truth exports: Honor encodes the discrete
    /// portrait profile in `EhdrEn word[10]` low byte (`0x02` for restrained `0x00030102`,
    /// `0x00` for dark-scene `0x00030100`), independent of `LuxIndex`. When `scene_word == 0`
    /// (JSON-only fallback), uses `adrc_gain < 3.5`.
    pub fn is_portrait_restrained(&self, adrc_gain: f64) -> bool {
        if self.scene_word != 0 {
            (self.scene_word & 0xFF) == 0x02
        } else {
            adrc_gain < TRACK2_PORTRAIT_ADRC_FALLBACK_THRESHOLD
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdrcSource {
    App7Float32,
    EhdrEnQuantizedFallback,
    DefaultFallback,
}

impl AdrcSource {
    pub fn as_str(self) -> &'static str {
        match self {
            AdrcSource::App7Float32 => "app7_float32",
            AdrcSource::EhdrEnQuantizedFallback => "ehdren_quantized_fallback",
            AdrcSource::DefaultFallback => "default_fallback",
        }
    }
}

#[derive(Clone, Debug)]
pub struct EhdrMetadata {
    pub primary_jpeg_bytes: usize,
    pub width: usize,
    pub height: usize,
    pub exif_orientation: Option<u16>,
    pub exif_payload_range: Option<Range<usize>>,
    pub live_mp4: Option<LiveMp4Location>,
    pub embedded_luma: Option<EmbeddedLumaLocation>,
    pub ehdr: EhdrControlBlock,
    pub app7_adrc_gain: f64,
    pub app7_adrc_source: AdrcSource,
    pub app9_tag3a_present: bool,
    pub app9_pipeline: String,
    pub lut256: [u32; 256],
    pub app9_ccm: Option<[[f32; 3]; 3]>,
    pub warnings: Vec<String>,
    pub(crate) primary: ParsedJpeg,
}

impl EhdrMetadata {
    pub fn shadow_mid_boost_ratio(&self) -> f64 {
        f64::from(self.lut256[0]) / 4096.0
    }

    pub fn rolloff_knee_index(&self) -> usize {
        let g0 = self.lut256[0];
        self.lut256.iter().position(|&v| v < g0).unwrap_or(255)
    }

    pub fn rolloff_end_index(&self) -> usize {
        self.lut256.iter().position(|&v| v <= 4096).unwrap_or(255)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UltraHdrParams {
    pub track: GainMapTrack,
    pub base_gain_linear: f64,
    pub gain_slope_linear: f64,
    pub max_content_boost_linear: f64,
    pub min_content_boost_linear: f64,
    pub gain_map_min_log2: f64,
    pub gain_map_max_log2: f64,
    pub gamma: f64,
    pub offset_sdr: f64,
    pub offset_hdr: f64,
    pub hdr_capacity_min_log2: f64,
    pub hdr_capacity_max_log2: f64,
    pub r_drc_weight: f64,
}

/// Parse JPEG segments from SOI (`0xFFD8`) to the first EOI (`0xFFD9`) after SOS.
pub fn parse_jpeg_structure(data: &[u8]) -> Result<ParsedJpeg> {
    if data.is_empty() {
        return fail("JPEG 数据为空");
    }
    if data.len() < 4 || data[0..2] != [0xFF, 0xD8] {
        return fail("文件不以 JPEG SOI (0xFFD8) 开头");
    }

    let n = data.len();
    let mut pos = 2usize;
    let mut segments = Vec::new();

    while pos < n {
        if data[pos] != 0xFF {
            return fail(format!(
                "JPEG 偏移 {pos} 处缺少 0xFF 标记前缀 (实际 0x{:02X})",
                data[pos]
            ));
        }
        let seg_start = pos;
        while pos < n && data[pos] == 0xFF {
            pos += 1;
        }
        if pos >= n {
            return fail(format!("JPEG 标记在偏移 {seg_start} 处被截断"));
        }
        let marker = data[pos];
        pos += 1;

        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if marker == 0xD9 {
            return fail("在 SOS 之前遇到 EOI (0xFFD9)");
        }
        if marker == 0xDA {
            if pos + 2 > n {
                return fail("JPEG SOS 段长度被截断");
            }
            let seg_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            if seg_len < 2 || pos + seg_len > n {
                return fail(format!("JPEG SOS 段长度无效 ({seg_len})"));
            }
            let mut scan_pos = pos + seg_len;
            loop {
                let Some(rel) = memchr::memchr(0xFF, &data[scan_pos..]) else {
                    return fail("JPEG 缺少 EOI (0xFFD9)");
                };
                let ff_idx = scan_pos + rel;
                if ff_idx + 1 >= n {
                    return fail("JPEG 缺少 EOI (0xFFD9)");
                }
                let nxt = data[ff_idx + 1];
                if nxt == 0x00 || (0xD0..=0xD7).contains(&nxt) {
                    scan_pos = ff_idx + 2;
                    continue;
                }
                if nxt == 0xFF {
                    scan_pos = ff_idx + 1;
                    continue;
                }
                if nxt == 0xD9 {
                    return Ok(ParsedJpeg {
                        segments,
                        sos_offset: seg_start,
                        eoi_end: ff_idx + 2,
                    });
                }
                scan_pos = ff_idx + 2;
            }
        } else {
            if pos + 2 > n {
                return fail(format!(
                    "JPEG 段 0xFF{marker:02X} 在偏移 {seg_start} 处长度被截断"
                ));
            }
            let seg_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            if seg_len < 2 || pos + seg_len > n {
                return fail(format!(
                    "JPEG 段 0xFF{marker:02X} 在偏移 {seg_start} 处长度无效 ({seg_len})"
                ));
            }
            segments.push(JpegSegment {
                marker,
                offset: seg_start,
                payload: (pos + 2)..(pos + seg_len),
            });
            pos += seg_len;
        }
    }

    fail("未能定位 JPEG SOS/EOI")
}

/// Read EXIF IFD0 Orientation tag (`0x0112`), returning `Some(1..=8)` if present.
pub fn read_exif_orientation(exif_payload: &[u8]) -> Option<u16> {
    if exif_payload.len() < 14 || !exif_payload.starts_with(b"Exif\0\0") {
        return None;
    }
    let t = Tiff::new(&exif_payload[6..]).ok()?;
    let (fields, _) = t.root().ok()?;
    let f = tiff::find(&fields, 0x0112)?;
    if f.ty != 3 || f.count < 1 {
        return None;
    }
    let val = if t.little {
        u16::from_le_bytes([f.value[0], f.value[1]])
    } else {
        u16::from_be_bytes([f.value[0], f.value[1]])
    };
    (1..=8).contains(&val).then_some(val)
}

/// Parse top-level ISO BMFF / MP4 boxes starting at offset 0.
/// Returns `(boxes, boxes_end_offset)`.
pub fn parse_mp4_boxes(mp4_data: &[u8]) -> (Vec<Mp4BoxInfo>, usize) {
    if mp4_data.len() < 16 {
        return (Vec::new(), 0);
    }
    let first_sz =
        u32::from_be_bytes([mp4_data[0], mp4_data[1], mp4_data[2], mp4_data[3]]) as usize;
    if &mp4_data[4..8] != b"ftyp" || first_sz < 16 || first_sz > mp4_data.len() {
        return (Vec::new(), 0);
    }

    let n = mp4_data.len();
    let mut pos = 0usize;
    let mut boxes = Vec::new();
    while pos + 8 <= n {
        let raw_sz = u32::from_be_bytes([
            mp4_data[pos],
            mp4_data[pos + 1],
            mp4_data[pos + 2],
            mp4_data[pos + 3],
        ]);
        let kind: [u8; 4] = [
            mp4_data[pos + 4],
            mp4_data[pos + 5],
            mp4_data[pos + 6],
            mp4_data[pos + 7],
        ];
        // Printable ASCII FourCC check prevents consuming non-MP4 trailing footers.
        if !kind.iter().all(|&b| (0x20..=0x7E).contains(&b)) {
            break;
        }
        let sz: usize = if raw_sz == 0 {
            n - pos
        } else if raw_sz == 1 {
            if pos + 16 > n {
                break;
            }
            let Ok(ext) = usize::try_from(u64::from_be_bytes([
                mp4_data[pos + 8],
                mp4_data[pos + 9],
                mp4_data[pos + 10],
                mp4_data[pos + 11],
                mp4_data[pos + 12],
                mp4_data[pos + 13],
                mp4_data[pos + 14],
                mp4_data[pos + 15],
            ])) else {
                break;
            };
            if ext < 16 || ext > n - pos {
                break;
            }
            ext
        } else {
            let s = raw_sz as usize;
            if s < 8 || s > n - pos {
                break;
            }
            s
        };
        boxes.push(Mp4BoxInfo {
            kind,
            offset: pos,
            size: sz,
        });
        pos += sz;
    }
    (boxes, pos)
}

/// Locate a valid MP4 container inside `tail_data` (`data[eoi_end..]`).
/// Returns `(rel_start, clean_len, boxes)` if present.
pub fn locate_live_mp4(tail_data: &[u8]) -> Option<(usize, usize, Vec<Mp4BoxInfo>)> {
    let mut search_pos = 0usize;
    while let Some(rel) = memchr::memmem::find(&tail_data[search_pos..], b"ftyp") {
        let ftyp_rel = search_pos + rel;
        if ftyp_rel >= 4 {
            let cand_start = ftyp_rel - 4;
            let (boxes, boxes_end) = parse_mp4_boxes(&tail_data[cand_start..]);
            let has_ftyp = boxes.first().is_some_and(|b| &b.kind == b"ftyp");
            let has_moov = boxes.iter().any(|b| &b.kind == b"moov");
            let has_mdat = boxes.iter().any(|b| &b.kind == b"mdat");
            if has_ftyp && has_moov && has_mdat {
                return Some((cand_start, boxes_end, boxes));
            }
        }
        search_pos = ftyp_rel + 4;
    }
    None
}

#[derive(Clone, Debug)]
pub enum ExtInfoOutcome {
    MissingExtInfo,
    MissingEhdrEn { reason: String },
    Found(EhdrControlBlock),
}

/// Validate the payload immediately preceding `[ext_json_len (u32 LE)][HiHonor_ExtInfo]`.
///
/// Observed real-camera values:
/// - 1-byte `\0` (standard photos without scene JSON)
/// - UTF-8 JSON object `{...}` optionally NUL-terminated (e.g. Portrait mode
///   `{"DType":"ELP-AN00","YG":"1","scene":"POR"}\0`, 44 bytes)
pub(crate) fn validate_extinfo_json(slice: &[u8]) -> Option<Option<String>> {
    if slice == [0] {
        return Some(None);
    }
    let trimmed_bytes = slice.strip_suffix(b"\0").unwrap_or(slice);
    if trimmed_bytes.len() < 2 || !trimmed_bytes.starts_with(b"{") || !trimmed_bytes.ends_with(b"}")
    {
        return None;
    }
    let text = std::str::from_utf8(trimmed_bytes).ok()?;
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    value.is_object().then(|| Some(text.to_string()))
}

fn decode_ehdren_struct(
    ehdr_bytes: &[u8],
    ext_trailer_bytes: usize,
    extinfo_json: Option<String>,
    entry_count: u32,
    entries: Vec<ExtInfoEntry>,
    entry_offset: u32,
    payload_size: u32,
) -> EhdrControlBlock {
    let u32_le = |at: usize| {
        u32::from_le_bytes([
            ehdr_bytes[at],
            ehdr_bytes[at + 1],
            ehdr_bytes[at + 2],
            ehdr_bytes[at + 3],
        ])
    };
    let version = u32_le(0);
    let mode_flags = u32_le(4);
    let camera_id = [ehdr_bytes[8], ehdr_bytes[9]];
    let zoom_x100 = u16::from_le_bytes([ehdr_bytes[10], ehdr_bytes[11]]);
    let analog_gain_x100 = u32_le(12);
    let exposure_10us = u32_le(16);
    let digital_gain_x100 = u32_le(20);
    let calibration_magic = u32_le(24);
    let lux_index = u32_le(28);
    let ehdr_weight = u32_le(32);
    let scene_word = u32_le(40);
    let adrc_x1000 = u32_le(84);

    EhdrControlBlock {
        ext_trailer_bytes,
        extinfo_json,
        entry_count,
        entries,
        tag_name: "HiHonor_EhdrEn".into(),
        entry_offset,
        payload_size,
        version,
        mode_flags,
        enabled: (mode_flags & 0xFF) != 0,
        camera_id,
        zoom_x100,
        analog_gain_x100,
        exposure_10us,
        digital_gain_x100,
        calibration_magic,
        lux_index,
        ehdr_weight,
        scene_word,
        adrc_x1000,
        luma_rel_range: None,
    }
}

/// Parse a `HiHonor_EhdrEn` reverse-TLV record at the end of `region`:
/// `[... optional luma ...][EhdrEn struct (payload_size B)][payload_size: u32][entry_offset: u32]["HiHonor_EhdrEn\0\0\0\0\0\0" (20B)]`.
fn parse_direct_ehdren_tail(
    region: &[u8],
    full_ext_len: usize,
    extinfo_json: Option<String>,
) -> Option<EhdrControlBlock> {
    if region.len() < 28 || !region.ends_with(EHDREN_TAG) {
        return None;
    }
    let len = region.len();
    let payload_size = u32::from_le_bytes([
        region[len - 28],
        region[len - 27],
        region[len - 26],
        region[len - 25],
    ]);
    let entry_offset = u32::from_le_bytes([
        region[len - 24],
        region[len - 23],
        region[len - 22],
        region[len - 21],
    ]);
    let payload_sz = payload_size as usize;
    let entry_off = entry_offset as usize;
    if payload_sz < 88 {
        return None;
    }
    let struct_end = len - 28;
    let struct_start = struct_end.checked_sub(payload_sz)?;
    if entry_off < payload_sz + 4 || (len - 24) < entry_off {
        return None;
    }
    let luma_start = (len - 24) - entry_off;
    let luma_rel_range = (luma_start < struct_start).then_some(luma_start..struct_start);
    let entry = ExtInfoEntry {
        tag_name: "HiHonor_EhdrEn".into(),
        payload_size,
        entry_offset,
    };
    let mut block = decode_ehdren_struct(
        &region[struct_start..struct_end],
        full_ext_len,
        extinfo_json,
        1,
        vec![entry],
        entry_offset,
        payload_size,
    );
    block.luma_rel_range = luma_rel_range;
    Some(block)
}

/// Parse Honor's EHDR trailer supporting all observed camera formats:
/// 1. Standard / Portrait `HiHonor_ExtInfo`:
///    `[...][EhdrEn struct][128][entry_offset]["HiHonor_EhdrEn\0.."][ext_json (N B)][N (u32 LE)]["HiHonor_ExtInfo\0.."]`
///    where `ext_json` is `\0` (N=1) or a JSON object such as `{"DType":"ELP-AN00","YG":"1","scene":"POR"}\0`.
/// 2. Direct `HiHonor_EhdrEn` trailer (omitting the `HiHonor_ExtInfo` wrapper):
///    `[...][EhdrEn struct][128][entry_offset]["HiHonor_EhdrEn\0.."]`.
/// 3. Multi-entry reverse TLV `HiHonor_ExtInfo` table fallback (`entry_count` × 29B entries).
pub fn parse_hihonor_extinfo(ext_region: &[u8]) -> ExtInfoOutcome {
    // Path 1 & 2: Ends with "HiHonor_ExtInfo\0\0\0\0\0"
    if ext_region.len() >= 24 && ext_region.ends_with(EXTINFO_MAGIC) {
        let len = ext_region.len();
        let val = u32::from_le_bytes([
            ext_region[len - 24],
            ext_region[len - 23],
            ext_region[len - 22],
            ext_region[len - 21],
        ]) as usize;

        // Path 1: Real Honor format where `val` is byte length of JSON/NUL ExtInfo payload.
        if (1..=MAX_EXTINFO_JSON_LEN).contains(&val) {
            if let Some(json_start) = len.checked_sub(24 + val) {
                let json_slice = &ext_region[json_start..len - 24];
                if let Some(extinfo_json) = validate_extinfo_json(json_slice) {
                    if let Some(block) =
                        parse_direct_ehdren_tail(&ext_region[..json_start], len, extinfo_json)
                    {
                        return ExtInfoOutcome::Found(block);
                    }
                }
            }
        }

        // Path 2: Multi-entry reverse TLV table fallback (29B per entry).
        let entry_count = val as u32;
        if entry_count == 0 || entry_count as usize > MAX_EXTINFO_ENTRIES {
            return ExtInfoOutcome::MissingEhdrEn {
                reason: format!("invalid_extinfo_entry_count ({entry_count})"),
            };
        }

        let table_size = entry_count as usize * EXTINFO_ENTRY_SIZE;
        let Some(table_start) = len.checked_sub(24 + table_size) else {
            return ExtInfoOutcome::MissingEhdrEn {
                reason: "truncated_extinfo_table".into(),
            };
        };

        let mut raw_entries: Vec<(ExtInfoEntry, usize)> = Vec::with_capacity(entry_count as usize);
        let mut ehdr_idx: Option<usize> = None;
        for i in 0..entry_count as usize {
            let epos = table_start + i * EXTINFO_ENTRY_SIZE;
            let payload_size = u32::from_le_bytes([
                ext_region[epos],
                ext_region[epos + 1],
                ext_region[epos + 2],
                ext_region[epos + 3],
            ]);
            let entry_offset = u32::from_le_bytes([
                ext_region[epos + 4],
                ext_region[epos + 5],
                ext_region[epos + 6],
                ext_region[epos + 7],
            ]);
            let tag_raw = &ext_region[epos + 8..epos + EXTINFO_ENTRY_SIZE];
            let z = tag_raw
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(tag_raw.len());
            let tag_name = String::from_utf8_lossy(&tag_raw[..z]).into_owned();
            if tag_name == "HiHonor_EhdrEn" && ehdr_idx.is_none() {
                ehdr_idx = Some(i);
            }
            raw_entries.push((
                ExtInfoEntry {
                    tag_name,
                    payload_size,
                    entry_offset,
                },
                epos,
            ));
        }

        let Some(ehdr_idx) = ehdr_idx else {
            return ExtInfoOutcome::MissingEhdrEn {
                reason: "missing_hihonor_ehdren".into(),
            };
        };

        let (ref ehdr_entry, entry_pos) = raw_entries[ehdr_idx];
        let payload_sz = ehdr_entry.payload_size as usize;
        let entry_off = ehdr_entry.entry_offset as usize;
        if payload_sz < 88 {
            return ExtInfoOutcome::MissingEhdrEn {
                reason: format!("invalid_ehdren_payload_size ({payload_sz})"),
            };
        }

        let mut candidates: Vec<usize> = Vec::with_capacity(5);
        let mut add_cand = |start: Option<usize>| {
            if let Some(s) = start {
                if s.checked_add(payload_sz)
                    .is_some_and(|end| end <= table_start)
                    && !candidates.contains(&s)
                {
                    candidates.push(s);
                }
            }
        };

        // 1) Relative to entry_offset field position: (entry_pos + 4) - entry_off
        add_cand((entry_pos + 4).checked_sub(entry_off));
        // 2) Contiguous reverse (last entry closest to table_start)
        let rev_cum = raw_entries[ehdr_idx..]
            .iter()
            .try_fold(0usize, |acc, (e, _)| {
                acc.checked_add(e.payload_size as usize)
            });
        add_cand(rev_cum.and_then(|c| table_start.checked_sub(c)));
        // 3) Contiguous forward (first entry closest to table_start)
        let fwd_cum = raw_entries[..=ehdr_idx]
            .iter()
            .try_fold(0usize, |acc, (e, _)| {
                acc.checked_add(e.payload_size as usize)
            });
        add_cand(fwd_cum.and_then(|c| table_start.checked_sub(c)));
        // 4) Relative to table_start: table_start - (entry_off - 4) and table_start - entry_off
        add_cand(
            entry_off
                .checked_sub(4)
                .and_then(|o| table_start.checked_sub(o)),
        );
        add_cand(table_start.checked_sub(entry_off));

        if candidates.is_empty() {
            return ExtInfoOutcome::MissingEhdrEn {
                reason: "ehdren_payload_out_of_bounds".into(),
            };
        }

        let score = |start: usize| -> i32 {
            let blob = &ext_region[start..start + payload_sz];
            let ver = u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]);
            let magic = u32::from_le_bytes([blob[24], blob[25], blob[26], blob[27]]);
            let mut s = 0i32;
            if magic == EHDR_CALIBRATION_MAGIC || (magic >> 16) as u16 == EHDR_CALIBRATION_PREFIX {
                s += 4;
            }
            if (0x0001..=0x0FFF).contains(&ver) {
                s += 2;
            }
            if payload_sz == 128 {
                s += 1;
            }
            s
        };

        let payload_start = candidates
            .iter()
            .enumerate()
            .max_by_key(|&(idx, &start)| (score(start), std::cmp::Reverse(idx)))
            .map(|(_, &start)| start)
            .unwrap();

        let entries = raw_entries.into_iter().map(|(e, _)| e).collect();
        return ExtInfoOutcome::Found(decode_ehdren_struct(
            &ext_region[payload_start..payload_start + payload_sz],
            len,
            None,
            entry_count,
            entries,
            entry_off as u32,
            payload_sz as u32,
        ));
    }

    // Path 3: Direct "HiHonor_EhdrEn\0\0\0\0\0\0" trailer without HiHonor_ExtInfo wrapper.
    if ext_region.len() >= 28 && ext_region.ends_with(EHDREN_TAG) {
        if let Some(block) = parse_direct_ehdren_tail(ext_region, ext_region.len(), None) {
            return ExtInfoOutcome::Found(block);
        }
        return ExtInfoOutcome::MissingEhdrEn {
            reason: "invalid_direct_ehdren_trailer".into(),
        };
    }

    ExtInfoOutcome::MissingExtInfo
}

/// Extract and decode all Honor proprietary EHDR metadata blocks.
///
/// Returns `Ok(None)` when the file is a valid JPEG without enabled Honor EHDR
/// metadata (`HiHonor_ExtInfo` missing, `HiHonor_EhdrEn` absent, or `enabled == false`).
/// Returns `Err` for malformed JPEG structure or missing strict ISP metadata.
pub fn parse_honor_ehdr(data: &[u8], strict_isp: bool) -> Result<Option<EhdrMetadata>> {
    let primary = parse_jpeg_structure(data)?;

    let mut exif_payload_range: Option<Range<usize>> = None;
    let mut app7_range: Option<Range<usize>> = None;
    let mut app9_range: Option<Range<usize>> = None;
    let mut width = 0usize;
    let mut height = 0usize;

    for seg in &primary.segments {
        let p = seg.payload(data);
        if seg.marker == 0xE1 && p.starts_with(b"Exif\0\0") && exif_payload_range.is_none() {
            exif_payload_range = Some(seg.payload.clone());
        } else if seg.marker == 0xE7 && app7_range.is_none() {
            app7_range = Some(seg.payload.clone());
        } else if seg.marker == 0xE9 && app9_range.is_none() {
            app9_range = Some(seg.payload.clone());
        } else if matches!(seg.marker, 0xC0..=0xC2) && p.len() >= 5 {
            height = u16::from_be_bytes([p[1], p[2]]) as usize;
            width = u16::from_be_bytes([p[3], p[4]]) as usize;
        }
    }

    if width == 0 || height == 0 {
        return fail("主图 JPEG 缺少有效 SOF 宽高");
    }

    let exif_orientation = exif_payload_range
        .as_ref()
        .and_then(|r| read_exif_orientation(&data[r.clone()]));

    let tail_data = &data[primary.eoi_end..];
    let (ext_region, live_mp4) =
        if let Some((rel_start, clean_len, boxes)) = locate_live_mp4(tail_data) {
            let mp4_start = primary.eoi_end + rel_start;
            let footer_bytes = &data[mp4_start + clean_len..];
            let footer = if footer_bytes.is_empty() {
                None
            } else {
                Some(String::from_utf8_lossy(footer_bytes).trim().to_string())
            };
            (
                &data[primary.eoi_end..mp4_start],
                Some(LiveMp4Location {
                    start: mp4_start,
                    clean_len,
                    boxes,
                    footer,
                }),
            )
        } else {
            (tail_data, None)
        };

    let ehdr = match parse_hihonor_extinfo(ext_region) {
        ExtInfoOutcome::MissingExtInfo | ExtInfoOutcome::MissingEhdrEn { .. } => {
            return Ok(None);
        }
        ExtInfoOutcome::Found(block) if !block.enabled => return Ok(None),
        ExtInfoOutcome::Found(block) => block,
    };

    // Detect embedded 1:1 grayscale luma JPEG (plain C-group or 5-byte obfuscated D/F-group).
    let embedded_luma = ehdr.luma_rel_range.as_ref().and_then(|rel| {
        let luma_slice = ext_region.get(rel.clone())?;
        if luma_slice.len() < 16 {
            return None;
        }
        let obfuscated =
            (ehdr.mode_flags & 0x0100_0000) != 0 && luma_slice.starts_with(&[0xFF, 0x67]);
        let valid = if obfuscated {
            unmask_obfuscated_luma_jpeg(luma_slice)
                .ok()
                .and_then(|u| parse_jpeg_structure(&u).ok().map(|p| p.eoi_end == u.len()))
                == Some(true)
        } else {
            parse_jpeg_structure(luma_slice)
                .ok()
                .is_some_and(|p| p.eoi_end == luma_slice.len())
        };
        valid.then(|| EmbeddedLumaLocation {
            range: (primary.eoi_end + rel.start)..(primary.eoi_end + rel.end),
            obfuscated,
        })
    });

    let mut warnings = Vec::new();

    // APP7 @332 float32 ADRC gain (with safe fallback to HiHonor_EhdrEn quantized ADRC)
    let mut app7_adrc_source = AdrcSource::App7Float32;
    let mut adrc_float: Option<f64> = None;
    if let Some(ref r) = app7_range {
        let app7 = &data[r.clone()];
        if app7.len() >= 336 {
            let cand = f64::from(f32::from_le_bytes([
                app7[332], app7[333], app7[334], app7[335],
            ]));
            if cand.is_finite() && (ADRC_MIN..=ADRC_MAX).contains(&cand) {
                adrc_float = Some(cand);
            }
        }
    }

    let app7_adrc_gain = match adrc_float {
        Some(v) => v,
        None => {
            if strict_isp {
                return fail_as(
                    ErrorKind::Malformed,
                    "APP7 @332 float32 ADRC 增益缺失或超出范围（strict ISP 模式）",
                );
            }
            let quant = ehdr.adrc_ratio_quantized();
            if quant.is_finite() && (ADRC_MIN..=ADRC_MAX).contains(&quant) {
                app7_adrc_source = AdrcSource::EhdrEnQuantizedFallback;
                warnings.push(format!(
                    "APP7 @332 ADRC 缺失或无效，已安全回退至 HiHonor_EhdrEn 量化 ADRC ({quant:.3}x)"
                ));
                quant
            } else {
                app7_adrc_source = AdrcSource::DefaultFallback;
                warnings.push("APP7 @332 与量化 ADRC 均缺失或无效，已安全回退至 1.0x".into());
                1.0
            }
        }
    };

    // APP9 Tag 0x3a LUT2 & CCM (with safe fallback to flat LUT2 = [4096; 256])
    let mut lut256 = [4096u32; 256];
    let mut app9_ccm: Option<[[f32; 3]; 3]> = None;
    let mut app9_pipeline = String::new();
    let mut app9_tag3a_present = false;

    if let Some(ref r) = app9_range {
        let app9 = &data[r.clone()];
        if let Some(idx0) = memchr::memmem::find(app9, b"\x00\xe9\xff\x00") {
            if idx0 + 8 <= app9.len() {
                let tlen0 = u32::from_le_bytes([
                    app9[idx0 + 4],
                    app9[idx0 + 5],
                    app9[idx0 + 6],
                    app9[idx0 + 7],
                ]) as usize;
                let end0 = (idx0 + 8).saturating_add(tlen0).min(app9.len());
                let pay0 = &app9[idx0 + 8..end0];
                let z = pay0.iter().position(|&b| b == 0).unwrap_or(pay0.len());
                app9_pipeline = String::from_utf8_lossy(&pay0[..z]).into_owned();
            }
        }

        if let Some(idx3a) = memchr::memmem::find(app9, b"\x3a\xe9\xff") {
            if idx3a + 2121 <= app9.len() {
                let tlen3a = u32::from_le_bytes([
                    app9[idx3a + 3],
                    app9[idx3a + 4],
                    app9[idx3a + 5],
                    app9[idx3a + 6],
                ]);
                if tlen3a >= 2114 {
                    for (i, slot) in lut256.iter_mut().enumerate() {
                        let at = idx3a + 1045 + i * 4;
                        *slot = u32::from_le_bytes([
                            app9[at],
                            app9[at + 1],
                            app9[at + 2],
                            app9[at + 3],
                        ]);
                    }
                    let mut ccm = [[0.0f32; 3]; 3];
                    for (r_i, ccm_row) in ccm.iter_mut().enumerate() {
                        for (c_i, slot) in ccm_row.iter_mut().enumerate() {
                            let at = idx3a + 2085 + (r_i * 3 + c_i) * 4;
                            *slot = f32::from_le_bytes([
                                app9[at],
                                app9[at + 1],
                                app9[at + 2],
                                app9[at + 3],
                            ]);
                        }
                    }
                    app9_ccm = Some(ccm);
                    app9_tag3a_present = true;
                }
            }
        }
    }

    if !app9_tag3a_present {
        if strict_isp {
            return fail_as(
                ErrorKind::Malformed,
                "APP9 Tag 0x3a (LUT2/CCM) 缺失或被截断（strict ISP 模式）",
            );
        }
        warnings.push(
            "APP9 Tag 0x3a 缺失或被截断，已安全回退至平坦 LUT2（纯解析逆 Reinhard 曲线）".into(),
        );
    }

    Ok(Some(EhdrMetadata {
        primary_jpeg_bytes: primary.eoi_end,
        width,
        height,
        exif_orientation,
        exif_payload_range,
        live_mp4,
        embedded_luma,
        ehdr,
        app7_adrc_gain,
        app7_adrc_source,
        app9_tag3a_present,
        app9_pipeline,
        lut256,
        app9_ccm,
        warnings,
        primary,
    }))
}

/// Unmask Honor's 5-marker obfuscated single-channel luma JPEG (`mode_flags & 0x01000000`),
/// restoring standard JPEG framing markers while leaving entropy-coded scan bytes untouched:
/// `0x67 -> 0xD8 (SOI)`, `0x79 -> 0xE0 (APP0)`, `0x82 -> 0xDB (DQT)`,
/// `0x65 -> 0xC0 (SOF0)`, `0x76 -> 0xD9 (EOI)`.
///
/// Plain JPEGs starting with `0xFF 0xD8` are returned unchanged.
pub fn unmask_obfuscated_luma_jpeg(luma: &[u8]) -> Result<Vec<u8>> {
    if luma.len() < 16 {
        return fail("荣耀内嵌亮度图长度不足");
    }
    if luma.starts_with(&[0xFF, 0xD8]) {
        return Ok(luma.to_vec());
    }
    if !luma.starts_with(&[0xFF, 0x67]) || !luma.ends_with(&[0xFF, 0x76]) {
        return fail("荣耀混淆亮度图起止标记无效");
    }
    let mut out = Vec::with_capacity(luma.len());
    out.extend_from_slice(&[0xFF, 0xD8]);
    let mut pos = 2usize;
    let n = luma.len();
    while pos < n {
        if luma[pos] != 0xFF {
            return fail("荣耀混淆亮度图段结构损坏");
        }
        while pos < n && luma[pos] == 0xFF {
            pos += 1;
        }
        if pos >= n {
            return fail("荣耀混淆亮度图标记被截断");
        }
        let m = luma[pos];
        pos += 1;
        if matches!(m, 0x67 | 0x76 | 0xD8 | 0xD9) {
            return fail("荣耀混淆亮度图包含非法起止标记");
        }
        if pos + 2 > n {
            return fail("荣耀混淆亮度图段长度被截断");
        }
        let seg_len = u16::from_be_bytes([luma[pos], luma[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > n {
            return fail("荣耀混淆亮度图段长度无效");
        }
        let mapped = match m {
            0x79 => 0xE0,
            0x82 => 0xDB,
            0x65 => 0xC0,
            other => other,
        };
        out.push(0xFF);
        out.push(mapped);
        out.extend_from_slice(&luma[pos..pos + seg_len]);
        pos += seg_len;
        if m == 0xDA {
            if pos > n - 2 {
                return fail("荣耀混淆亮度图缺少扫描数据");
            }
            out.extend_from_slice(&luma[pos..n - 2]);
            out.extend_from_slice(&[0xFF, 0xD9]);
            return Ok(out);
        }
    }
    fail("荣耀混淆亮度图缺少 SOS 扫描段")
}

/// Derive Ultra HDR / ISO 21496-1 Gain Map metadata using the empirically calibrated
/// dual-track Honor official ground-truth model:
/// - **Track 1 (`EmbeddedLuma`)**: 1:1 embedded official luma JPEG -> `GainMapMax = 1.943416 EV`
///   (`3.846x`), `OffsetSDR = OffsetHDR = 0.0001`.
/// - **Track 2 (`ToneCurveLive` / `ToneCurvePortrait`)**: no embedded luma ->
///   - Live / non-portrait: `G(Y_lin) = 1.267 + 0.233 * Y_lin`, `GainMapMax = log2(1.50)`.
///   - Portrait (`scene:"POR"` or `word[10] >> 16 == 3`): discrete profile selected by
///     `EhdrEn word[10] & 0xFF` (`0x02` restrained `1.138 + 0.158 * Y_lin`, `GainMapMax =
///     log2(1.30)`; `0x00` dark-scene `1.170 + 0.300 * Y_lin`, `GainMapMax = log2(1.50)`),
///     falling back to `ADRC < 3.5` when `word[10] == 0`.
pub fn compute_ultrahdr_params(meta: &EhdrMetadata) -> UltraHdrParams {
    let r_drc = meta.shadow_mid_boost_ratio();
    let (track, base_gain, gain_slope, b_max, gain_max_log2) = if meta.embedded_luma.is_some() {
        let stops = TRACK1_STOPS;
        (
            GainMapTrack::EmbeddedLuma,
            crate::engine::hdr::honor::profile::COEFFICIENTS[0].exp2(),
            0.0,
            stops.exp2(),
            stops,
        )
    } else if meta.ehdr.is_portrait() {
        if meta.ehdr.is_portrait_restrained(meta.app7_adrc_gain) {
            (
                GainMapTrack::ToneCurvePortrait,
                TRACK2_PORTRAIT_RESTRAINED_BASE_GAIN,
                TRACK2_PORTRAIT_RESTRAINED_GAIN_SLOPE,
                TRACK2_PORTRAIT_RESTRAINED_MAX_GAIN,
                TRACK2_PORTRAIT_RESTRAINED_MAX_GAIN.log2(),
            )
        } else {
            (
                GainMapTrack::ToneCurvePortrait,
                TRACK2_PORTRAIT_LOWLIGHT_BASE_GAIN,
                TRACK2_PORTRAIT_LOWLIGHT_GAIN_SLOPE,
                TRACK2_PORTRAIT_LOWLIGHT_MAX_GAIN,
                TRACK2_PORTRAIT_LOWLIGHT_MAX_GAIN.log2(),
            )
        }
    } else {
        (
            GainMapTrack::ToneCurveLive,
            TRACK2_LIVE_BASE_GAIN,
            TRACK2_LIVE_GAIN_SLOPE,
            TRACK2_LIVE_MAX_GAIN,
            TRACK2_LIVE_MAX_GAIN.log2(),
        )
    };

    let r_drc_log2 = r_drc.max(1.0).log2();
    let r_drc_weight = (r_drc_log2 / gain_max_log2.max(1e-5)).clamp(0.0, 1.0);

    UltraHdrParams {
        track,
        base_gain_linear: base_gain,
        gain_slope_linear: gain_slope,
        max_content_boost_linear: b_max,
        min_content_boost_linear: 1.0,
        gain_map_min_log2: 0.0,
        gain_map_max_log2: gain_max_log2,
        gamma: 1.0,
        offset_sdr: CALIBRATED_OFFSET,
        offset_hdr: CALIBRATED_OFFSET,
        hdr_capacity_min_log2: 0.0,
        hdr_capacity_max_log2: gain_max_log2,
        r_drc_weight,
    }
}
