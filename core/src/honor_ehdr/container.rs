//! Lossless Ultra HDR v1.1 + ISO/IEC 21496-1 + CIPA DC-007 MPF container
//! packaging, EXIF IFD1 thumbnail stripping, ITU-T T.81 frame-table ordering,
//! and independent structural validation.

use super::parse::{
    parse_jpeg_structure, parse_mp4_boxes, read_exif_orientation, EhdrMetadata, JpegSegment,
    UltraHdrParams,
};
use crate::platform::portable;
use crate::pyxml::{self, Element};
use crate::xmp::{CAMERA, CONTAINER, HDR, ITEM, RDF};
use crate::{fail, jpeg, Result};

pub const JFIF_PAYLOAD: &[u8] = b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0";
pub const XMP_NS: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
pub const ISO_NS: &[u8] = b"urn:iso:std:iso:ts:21496:-1\0";
pub const ICC_SIG: &[u8] = b"ICC_PROFILE\0";
pub const MPF_SIG: &[u8] = b"MPF\0";
pub const XPACKET_BEGIN: &str = "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n";
pub const XPACKET_END: &str = "\n<?xpacket end=\"w\"?>";

/// Exact TIFF-relative offset of `MPEntry` data in our 3-tag CIPA DC-007 Index IFD:
/// `MM\0*` (4) + `IFD_off` (4) + `count` (2) + `3 * 12` (36) + `next_IFD` (4) = 50.
pub const MPF_ENTRY_TIFF_OFFSET: u32 = 50;
const MPF_PAYLOAD_LEN: usize = 86;
const MPF_SEGMENT_LEN: usize = 4 + MPF_PAYLOAD_LEN;

fn read_u16(buf: &[u8], off: usize, little: bool) -> Option<u16> {
    let b: [u8; 2] = buf.get(off..off + 2)?.try_into().ok()?;
    Some(if little {
        u16::from_le_bytes(b)
    } else {
        u16::from_be_bytes(b)
    })
}

fn read_u32(buf: &[u8], off: usize, little: bool) -> Option<u32> {
    let b: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(if little {
        u32::from_le_bytes(b)
    } else {
        u32::from_be_bytes(b)
    })
}

fn find_ifd1_thumbnail_range(tiff: &[u8], little: bool, ifd1_off: usize) -> Option<(usize, usize)> {
    let count = read_u16(tiff, ifd1_off, little)? as usize;
    let mut thumb_off: Option<usize> = None;
    let mut thumb_len: Option<usize> = None;
    for i in 0..count {
        let off = ifd1_off + 2 + i * 12;
        if off + 12 > tiff.len() {
            break;
        }
        let tag = read_u16(tiff, off, little)?;
        let typ = read_u16(tiff, off + 2, little)?;
        let cnt = read_u32(tiff, off + 4, little)?;
        if tag == 0x0201 && typ == 4 && cnt == 1 {
            thumb_off = Some(read_u32(tiff, off + 8, little)? as usize);
        } else if tag == 0x0202 && typ == 4 && cnt == 1 {
            thumb_len = Some(read_u32(tiff, off + 8, little)? as usize);
        }
    }
    match (thumb_off, thumb_len) {
        (Some(o), Some(l)) if o.checked_add(l).is_some_and(|e| e <= tiff.len()) => Some((o, l)),
        _ => None,
    }
}

/// Remove `IFD1` (embedded JPEG thumbnail) from an APP1 `Exif\0\0` payload while
/// preserving IFD0 (including `Orientation`, Make, Model), ExifIFD, InteropIFD,
/// MakerNote, and GPSIFD intact.
///
/// Prevents naive/streaming Ultra HDR parsers from mistaking embedded thumbnail
/// `FF D8` / `FF D9` markers for the Secondary Gain Map JPEG stream.
pub fn strip_exif_thumbnail(exif_payload: &[u8]) -> Vec<u8> {
    if exif_payload.len() < 14 || !exif_payload.starts_with(b"Exif\0\0") {
        return exif_payload.to_vec();
    }
    let tiff = &exif_payload[6..];
    let little = if tiff.starts_with(b"MM\0*") {
        false
    } else if tiff.starts_with(b"II*\0") {
        true
    } else {
        return exif_payload.to_vec();
    };

    let Some(ifd0_off) = read_u32(tiff, 4, little).map(|v| v as usize) else {
        return exif_payload.to_vec();
    };
    let Some(entry_count) = read_u16(tiff, ifd0_off, little).map(|v| v as usize) else {
        return exif_payload.to_vec();
    };
    let Some(next_ifd_pos) = entry_count
        .checked_mul(12)
        .and_then(|n| ifd0_off.checked_add(2)?.checked_add(n))
    else {
        return exif_payload.to_vec();
    };
    if next_ifd_pos + 4 > tiff.len() {
        return exif_payload.to_vec();
    }
    let Some(ifd1_off) = read_u32(tiff, next_ifd_pos, little).map(|v| v as usize) else {
        return exif_payload.to_vec();
    };
    if ifd1_off == 0 || ifd1_off >= tiff.len() {
        return exif_payload.to_vec();
    }

    let thumb_range = find_ifd1_thumbnail_range(tiff, little, ifd1_off);

    // Fast path: standard camera EXIF where IFD1 + thumbnail live at the end of TIFF.
    if ifd1_off > next_ifd_pos + 4 {
        let mut mut_tiff = tiff[..ifd1_off].to_vec();
        mut_tiff[next_ifd_pos..next_ifd_pos + 4].fill(0);
        // Defensive: if thumbnail data somehow preceded IFD1, zero it too.
        if let Some((o, l)) = thumb_range {
            if o + l <= mut_tiff.len() {
                mut_tiff[o..o + l].fill(0);
            }
        }
        let mut out = Vec::with_capacity(6 + mut_tiff.len());
        out.extend_from_slice(b"Exif\0\0");
        out.extend_from_slice(&mut_tiff);
        return out;
    }

    // Fallback path: reordered TIFF (e.g., edited IFD0 appended after IFD1).
    let mut mut_tiff = tiff.to_vec();
    mut_tiff[next_ifd_pos..next_ifd_pos + 4].fill(0);
    if let Some((o, l)) = thumb_range {
        mut_tiff[o..o + l].fill(0);
    }
    let mut out = Vec::with_capacity(6 + mut_tiff.len());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(&mut_tiff);
    out
}

/// Ensure strict ITU-T T.81 / hardware-decoder segment order before SOS:
/// `others (non-APP except APP13) -> DQT (0xDB) -> SOF (0xC0..=0xC3) -> DHT (0xC4) -> DRI (0xDD)`.
///
/// Apple ImageIO emits `SOF0` before `DQT`, which strict decoders reject;
/// reordering normalizes every encoded Gain Map JPEG across platforms.
pub fn reorder_frame_tables(segments: &[JpegSegment]) -> Vec<&JpegSegment> {
    let mut dqts = Vec::new();
    let mut sofs = Vec::new();
    let mut dhts = Vec::new();
    let mut dris = Vec::new();
    let mut others = Vec::new();

    for seg in segments {
        if (0xE0..=0xEF).contains(&seg.marker) && seg.marker != 0xED {
            continue;
        }
        match seg.marker {
            0xDB => dqts.push(seg),
            0xC0..=0xC3 => sofs.push(seg),
            0xC4 => dhts.push(seg),
            0xDD => dris.push(seg),
            _ => others.push(seg),
        }
    }

    let mut out =
        Vec::with_capacity(others.len() + dqts.len() + sofs.len() + dhts.len() + dris.len());
    out.extend(others);
    out.extend(dqts);
    out.extend(sofs);
    out.extend(dhts);
    out.extend(dris);
    out
}

/// Primary XMP payload (`http://ns.adobe.com/xap/1.0/\0` + `<?xpacket?>`-wrapped XML).
pub fn generate_primary_xmp(
    secondary_jpeg_len: usize,
    motion_photo: Option<(usize, i64)>,
) -> Vec<u8> {
    let (gcamera_attrs, motion_item) = match motion_photo {
        Some((mp_len, ts_us)) => (
            format!(
                "      xmlns:GCamera=\"{CAMERA}\"\n\
                 \x20     GCamera:MotionPhoto=\"1\"\n\
                 \x20     GCamera:MotionPhotoVersion=\"1\"\n\
                 \x20     GCamera:MotionPhotoPresentationTimestampUs=\"{ts_us}\"\n"
            ),
            format!(
                "          <rdf:li rdf:parseType=\"Resource\">\n\
                 \x20           <Container:Item\n\
                 \x20             Item:Semantic=\"MotionPhoto\"\n\
                 \x20             Item:Mime=\"video/mp4\"\n\
                 \x20             Item:Length=\"{mp_len}\"/>\n\
                 \x20         </rdf:li>\n"
            ),
        ),
        None => (String::new(), String::new()),
    };

    let xml = format!(
        "{XPACKET_BEGIN}<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Adobe XMP Core 5.1.2\">\n\
         \x20 <rdf:RDF xmlns:rdf=\"{RDF}\">\n\
         \x20   <rdf:Description rdf:about=\"\"\n\
         \x20     xmlns:Container=\"{CONTAINER}\"\n\
         \x20     xmlns:Item=\"{ITEM}\"\n\
         \x20     xmlns:hdrgm=\"{HDR}\"\n\
         {gcamera_attrs}\
         \x20     hdrgm:Version=\"1.0\">\n\
         \x20     <Container:Directory>\n\
         \x20       <rdf:Seq>\n\
         \x20         <rdf:li rdf:parseType=\"Resource\">\n\
         \x20           <Container:Item\n\
         \x20             Item:Semantic=\"Primary\"\n\
         \x20             Item:Mime=\"image/jpeg\"/>\n\
         \x20         </rdf:li>\n\
         \x20         <rdf:li rdf:parseType=\"Resource\">\n\
         \x20           <Container:Item\n\
         \x20             Item:Semantic=\"GainMap\"\n\
         \x20             Item:Mime=\"image/jpeg\"\n\
         \x20             Item:Length=\"{secondary_jpeg_len}\"/>\n\
         \x20         </rdf:li>\n\
         {motion_item}\
         \x20       </rdf:Seq>\n\
         \x20     </Container:Directory>\n\
         \x20   </rdf:Description>\n\
         \x20 </rdf:RDF>\n\
         </x:xmpmeta>{XPACKET_END}"
    );

    let mut payload = Vec::with_capacity(XMP_NS.len() + xml.len());
    payload.extend_from_slice(XMP_NS);
    payload.extend_from_slice(xml.as_bytes());
    payload
}

/// Secondary Gain Map XMP payload (`http://ns.adobe.com/xap/1.0/\0` + `<?xpacket?>`-wrapped XML).
pub fn generate_secondary_xmp(params: &UltraHdrParams) -> Vec<u8> {
    let xml = format!(
        "{XPACKET_BEGIN}<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Adobe XMP Core 5.5.0\">\n\
         \x20 <rdf:RDF xmlns:rdf=\"{RDF}\">\n\
         \x20   <rdf:Description rdf:about=\"\"\n\
         \x20     xmlns:hdrgm=\"{HDR}\"\n\
         \x20     hdrgm:Version=\"1.0\"\n\
         \x20     hdrgm:GainMapMin=\"{:.6}\"\n\
         \x20     hdrgm:GainMapMax=\"{:.6}\"\n\
         \x20     hdrgm:Gamma=\"{:.6}\"\n\
         \x20     hdrgm:OffsetSDR=\"{:.6}\"\n\
         \x20     hdrgm:OffsetHDR=\"{:.6}\"\n\
         \x20     hdrgm:HDRCapacityMin=\"{:.6}\"\n\
         \x20     hdrgm:HDRCapacityMax=\"{:.6}\"\n\
         \x20     hdrgm:BaseRenditionIsHDR=\"False\"/>\n\
         \x20 </rdf:RDF>\n\
         </x:xmpmeta>{XPACKET_END}",
        params.gain_map_min_log2,
        params.gain_map_max_log2,
        params.gamma,
        params.offset_sdr,
        params.offset_hdr,
        params.hdr_capacity_min_log2,
        params.hdr_capacity_max_log2,
    );

    let mut payload = Vec::with_capacity(XMP_NS.len() + xml.len());
    payload.extend_from_slice(XMP_NS);
    payload.extend_from_slice(xml.as_bytes());
    payload
}

/// Primary ISO/IEC 21496-1 APP2 version header (`min_version=0, writer_version=0`).
pub fn generate_iso21496_primary_payload() -> Vec<u8> {
    let mut payload = Vec::with_capacity(ISO_NS.len() + 4);
    payload.extend_from_slice(ISO_NS);
    payload.extend_from_slice(&[0, 0, 0, 0]);
    payload
}

fn encode_rational_i32(value: f64) -> (i32, u32) {
    if value.abs() < 1e-12 {
        (0, 1)
    } else if (value - 0.0001).abs() < 1e-9 {
        (1, 10_000)
    } else if (value - 1.0 / 64.0).abs() < 1e-9 {
        (1, 64)
    } else {
        const DENOM: u32 = 1_000_000;
        ((value * f64::from(DENOM)).round() as i32, DENOM)
    }
}

fn encode_rational_u32(value: f64) -> (u32, u32) {
    if (value - 1.0).abs() < 1e-9 {
        (1, 1)
    } else {
        const DENOM: u32 = 1_000_000;
        ((value * f64::from(DENOM)).round().max(1.0) as u32, DENOM)
    }
}

/// Secondary ISO/IEC 21496-1 APP2 payload: 61 bytes big-endian rationals
/// (`flags = 0x40`: single-channel monochrome + `useBaseColorSpace = true`).
pub fn generate_iso21496_secondary_payload(params: &UltraHdrParams) -> Vec<u8> {
    const DENOM: u32 = 1_000_000;
    let gmax_n = (params.gain_map_max_log2 * f64::from(DENOM)).round() as i32;
    let gmin_n = (params.gain_map_min_log2 * f64::from(DENOM)).round() as i32;
    let (gam_n, gam_d) = encode_rational_u32(params.gamma);
    let (bo_n, bo_d) = encode_rational_i32(params.offset_sdr);
    let (ao_n, ao_d) = encode_rational_i32(params.offset_hdr);

    let mut payload = Vec::with_capacity(ISO_NS.len() + 61);
    payload.extend_from_slice(ISO_NS);
    // min_version (u16), writer_version (u16), flags (u8 = 0x40)
    payload.extend_from_slice(&0u16.to_be_bytes());
    payload.extend_from_slice(&0u16.to_be_bytes());
    payload.push(0x40);
    // base_hdr_headroom (0 / 1), alternate_hdr_headroom (gmax_n / 1_000_000)
    payload.extend_from_slice(&0u32.to_be_bytes());
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.extend_from_slice(&(gmax_n.max(0) as u32).to_be_bytes());
    payload.extend_from_slice(&DENOM.to_be_bytes());
    // gain_map_min (i32/u32), gain_map_max (i32/u32), gamma (u32/u32),
    // base_offset (i32/u32), alternate_offset (i32/u32)
    payload.extend_from_slice(&gmin_n.to_be_bytes());
    payload.extend_from_slice(&DENOM.to_be_bytes());
    payload.extend_from_slice(&gmax_n.to_be_bytes());
    payload.extend_from_slice(&DENOM.to_be_bytes());
    payload.extend_from_slice(&gam_n.to_be_bytes());
    payload.extend_from_slice(&gam_d.to_be_bytes());
    payload.extend_from_slice(&bo_n.to_be_bytes());
    payload.extend_from_slice(&bo_d.to_be_bytes());
    payload.extend_from_slice(&ao_n.to_be_bytes());
    payload.extend_from_slice(&ao_d.to_be_bytes());
    debug_assert_eq!(payload.len(), ISO_NS.len() + 61);
    payload
}

/// Bit-exact CIPA DC-007 MPF Index IFD (Big-Endian `MM\0*`).
///
/// Layout relative to `MM\0*` (at `buf[4..]`):
/// - `0..4`   : `MM\0*`
/// - `4..8`   : Index IFD offset = `8`
/// - `8..10`  : Tag count = `3`
/// - `10..22` : Tag `0xB000` `MPFVersion` = `"0100"`
/// - `22..34` : Tag `0xB001` `NumberOfImages` = `2`
/// - `34..46` : Tag `0xB002` `MPEntry` (`type=7`, `count=32`, `value_offset=50`)
/// - `46..50` : Next/Attribute IFD offset = `0`
/// - `50..66` : MP Entry 0 (Primary, attr `0x00030000`)
/// - `66..82` : MP Entry 1 (Secondary, attr `0x00000000`)
///
/// Total payload = 4 (`MPF\0`) + 82 = 86 bytes (90-byte APP2 segment).
pub fn generate_mpf_payload(
    primary_size: u32,
    primary_offset: u32,
    secondary_size: u32,
    secondary_offset: u32,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(MPF_PAYLOAD_LEN);
    buf.extend_from_slice(MPF_SIG);
    buf.extend_from_slice(b"MM\0*");
    buf.extend_from_slice(&8u32.to_be_bytes());
    buf.extend_from_slice(&3u16.to_be_bytes());

    // Tag 1: 0xB000 MPFVersion = "0100"
    buf.extend_from_slice(&0xB000u16.to_be_bytes());
    buf.extend_from_slice(&7u16.to_be_bytes());
    buf.extend_from_slice(&4u32.to_be_bytes());
    buf.extend_from_slice(b"0100");

    // Tag 2: 0xB001 NumberOfImages = 2
    buf.extend_from_slice(&0xB001u16.to_be_bytes());
    buf.extend_from_slice(&4u16.to_be_bytes());
    buf.extend_from_slice(&1u32.to_be_bytes());
    buf.extend_from_slice(&2u32.to_be_bytes());

    // Tag 3: 0xB002 MPEntry -> strictly offset 50 relative to MM\0*!
    buf.extend_from_slice(&0xB002u16.to_be_bytes());
    buf.extend_from_slice(&7u16.to_be_bytes());
    buf.extend_from_slice(&32u32.to_be_bytes());
    let mp_entry_offset = ((buf.len() - MPF_SIG.len()) + 4 + 4) as u32;
    assert_eq!(mp_entry_offset, MPF_ENTRY_TIFF_OFFSET);
    buf.extend_from_slice(&mp_entry_offset.to_be_bytes());

    // Next/Attribute IFD offset = 0
    buf.extend_from_slice(&0u32.to_be_bytes());
    assert_eq!((buf.len() - MPF_SIG.len()) as u32, MPF_ENTRY_TIFF_OFFSET);

    // MP Entry 0: Primary JPEG (0x00030000 = Baseline MP Primary Image)
    buf.extend_from_slice(&0x0003_0000u32.to_be_bytes());
    buf.extend_from_slice(&primary_size.to_be_bytes());
    buf.extend_from_slice(&primary_offset.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());

    // MP Entry 1: Secondary GainMap JPEG (0x00000000 = Undefined dependent JPEG)
    buf.extend_from_slice(&0x0000_0000u32.to_be_bytes());
    buf.extend_from_slice(&secondary_size.to_be_bytes());
    buf.extend_from_slice(&secondary_offset.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());

    assert_eq!(buf.len(), MPF_PAYLOAD_LEN);
    buf
}

/// Package an encoded 1-channel grayscale Gain Map JPEG with canonical headers
/// and strictly ordered frame tables (`DQT -> SOF0 -> DHT -> DRI -> SOS..EOI`).
pub fn package_secondary_gainmap_jpeg(
    raw_gm_jpeg: &[u8],
    params: &UltraHdrParams,
) -> Result<Vec<u8>> {
    let parsed = parse_jpeg_structure(raw_gm_jpeg)?;
    let ordered = reorder_frame_tables(&parsed.segments);

    let mut out = Vec::with_capacity(raw_gm_jpeg.len() + 1024);
    out.extend_from_slice(&[0xFF, 0xD8]);
    out.extend_from_slice(&jpeg::app(0xE0, JFIF_PAYLOAD)?);
    out.extend_from_slice(&jpeg::app(0xE1, &generate_secondary_xmp(params))?);
    out.extend_from_slice(&jpeg::app(
        0xE2,
        &generate_iso21496_secondary_payload(params),
    )?);
    for seg in ordered {
        out.extend_from_slice(&jpeg::app(seg.marker, seg.payload(raw_gm_jpeg))?);
    }
    out.extend_from_slice(&raw_gm_jpeg[parsed.sos_offset..parsed.eoi_end]);
    Ok(out)
}

/// Losslessly reassemble Primary JPEG + Secondary Gain Map JPEG (+ optional
/// MotionPhoto MP4) with zero re-encoding of the primary `SOS..EOI` bitstream.
pub fn assemble_ultrahdr_jpeg(
    raw_file_bytes: &[u8],
    meta: &EhdrMetadata,
    secondary_jpeg: &[u8],
    icc_bytes: &[u8],
    motion_photo_bytes: Option<&[u8]>,
    motion_photo_timestamp_us: i64,
) -> Result<Vec<u8>> {
    let mp_opt = motion_photo_bytes
        .filter(|b| !b.is_empty())
        .map(|b| (b.len(), motion_photo_timestamp_us));

    let ordered_tables = reorder_frame_tables(&meta.primary.segments);
    let mut tables_buf = Vec::new();
    for seg in ordered_tables {
        tables_buf.extend_from_slice(&jpeg::app(seg.marker, seg.payload(raw_file_bytes))?);
    }
    let sos_to_eoi = &raw_file_bytes[meta.primary.sos_offset..meta.primary.eoi_end];

    let mut dest = Vec::with_capacity(
        meta.primary_jpeg_bytes
            + secondary_jpeg.len()
            + motion_photo_bytes.map_or(0, <[u8]>::len)
            + 8192,
    );
    dest.extend_from_slice(&[0xFF, 0xD8]);

    // 1. APP0 JFIF (first marker per JFIF spec)
    dest.extend_from_slice(&jpeg::app(0xE0, JFIF_PAYLOAD)?);

    // 2. APP1 EXIF (IFD1 thumbnail stripped; camera params, GPS & Orientation preserved)
    if let Some(ref exif_range) = meta.exif_payload_range {
        let stripped = strip_exif_thumbnail(&raw_file_bytes[exif_range.clone()]);
        dest.extend_from_slice(&jpeg::app(0xE1, &stripped)?);
    }

    // 3. APP1 Primary XMP (<?xpacket?> + GContainer Directory + hdrgm:Version="1.0")
    dest.extend_from_slice(&jpeg::app(
        0xE1,
        &generate_primary_xmp(secondary_jpeg.len(), mp_opt),
    )?);

    // 4. APP2 Primary ICC Profile (sRGB)
    for seg in portable::icc_segments(icc_bytes)? {
        dest.extend_from_slice(&seg);
    }

    // 5. APP2 Primary ISO 21496-1 version header
    dest.extend_from_slice(&jpeg::app(0xE2, &generate_iso21496_primary_payload())?);

    // 6. APP2 MPF Index IFD placed BEFORE DQT/SOF0 (CIPA DC-007 Section 5.1)
    let mpf_pos = dest.len();
    let primary_image_size = mpf_pos + MPF_SEGMENT_LEN + tables_buf.len() + sos_to_eoi.len();
    let secondary_image_offset = primary_image_size
        .checked_sub(mpf_pos + 8)
        .ok_or_else(|| crate::Error::new("MPF 副图偏移计算下溢"))?;
    let primary_size_u32 = u32::try_from(primary_image_size)
        .map_err(|_| crate::Error::new("主图 JPEG 超过 MPF 32 位长度上限"))?;
    let secondary_size_u32 = u32::try_from(secondary_jpeg.len())
        .map_err(|_| crate::Error::new("Gain Map JPEG 超过 MPF 32 位长度上限"))?;
    let secondary_off_u32 = u32::try_from(secondary_image_offset)
        .map_err(|_| crate::Error::new("Gain Map MPF 偏移超过 32 位上限"))?;
    let mpf_seg = jpeg::app(
        0xE2,
        &generate_mpf_payload(primary_size_u32, 0, secondary_size_u32, secondary_off_u32),
    )?;
    assert_eq!(mpf_seg.len(), MPF_SEGMENT_LEN);
    dest.extend_from_slice(&mpf_seg);

    // 7. Frame & quantization/Huffman tables + lossless Primary SOS..EOI
    dest.extend_from_slice(&tables_buf);
    dest.extend_from_slice(sos_to_eoi);
    assert_eq!(dest.len(), primary_image_size);

    // 8. Secondary Gain Map JPEG
    dest.extend_from_slice(secondary_jpeg);

    // 9. Optional MotionPhoto MP4 immediately after Secondary Gain Map EOI
    if let Some(mp4) = motion_photo_bytes {
        if !mp4.is_empty() {
            dest.extend_from_slice(mp4);
        }
    }

    Ok(dest)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Iso21496Decoded {
    pub min_version: u16,
    pub writer_version: u16,
    pub flags: u8,
    pub alternate_headroom_log2: f64,
    pub gain_map_max_log2: f64,
    pub gamma: f64,
    pub offset_sdr: f64,
    pub offset_hdr: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ValidationReport {
    pub has_exif: bool,
    pub exif_no_embedded_jpeg: bool,
    pub exif_orientation: Option<u16>,
    pub has_icc_profile: bool,
    pub has_iso21496_primary: bool,
    pub mpf_before_dqt: bool,
    pub mp_entry_tiff_offset: u32,
    pub primary_dimensions: (usize, usize),
    pub gainmap_dimensions: (usize, usize),
    pub iso21496: Iso21496Decoded,
    pub motion_photo_bytes: Option<usize>,
}

fn verify_mpf_ifd(
    payload: &[u8],
    seg_off: usize,
    primary_eoi: usize,
    secondary_len: usize,
) -> Result<u32> {
    if !payload.starts_with(MPF_SIG) {
        return fail("MPF 签名无效");
    }
    let tiff = &payload[4..];
    let tiff_abs_offset = seg_off + 8;
    if tiff.len() < 8 || &tiff[0..4] != b"MM\0*" {
        return fail("MPF 必须使用大端序 MM\\0* 头");
    }
    let ifd_off = u32::from_be_bytes([tiff[4], tiff[5], tiff[6], tiff[7]]) as usize;
    if ifd_off + 2 > tiff.len() {
        return fail("MPF IFD 偏移越界");
    }
    let tag_count = u16::from_be_bytes([tiff[ifd_off], tiff[ifd_off + 1]]) as usize;
    if tag_count != 3 {
        return fail(format!("MPF Tag 数量期望 3，实际 {tag_count}"));
    }

    let mut pos = ifd_off + 2;
    let mut prev_tag = 0u16;
    let mut num_images = 0u32;
    let mut mp_entry_off = 0u32;
    let mut mp_entry_bytes = 0u32;

    for _ in 0..tag_count {
        if pos + 12 > tiff.len() {
            return fail("MPF Tag 表被截断");
        }
        let tag_id = u16::from_be_bytes([tiff[pos], tiff[pos + 1]]);
        let tag_type = u16::from_be_bytes([tiff[pos + 2], tiff[pos + 3]]);
        let count =
            u32::from_be_bytes([tiff[pos + 4], tiff[pos + 5], tiff[pos + 6], tiff[pos + 7]]);
        let val_or_off =
            u32::from_be_bytes([tiff[pos + 8], tiff[pos + 9], tiff[pos + 10], tiff[pos + 11]]);
        if tag_id <= prev_tag {
            return fail("MPF Tag ID 未按升序排列");
        }
        prev_tag = tag_id;
        match tag_id {
            0xB000 => {
                if tag_type != 7 || count != 4 || &tiff[pos + 8..pos + 12] != b"0100" {
                    return fail("MPF Version Tag 无效");
                }
            }
            0xB001 => {
                if tag_type != 4 || count != 1 {
                    return fail("MPF NumberOfImages Tag 无效");
                }
                num_images = val_or_off;
            }
            0xB002 => {
                if tag_type != 7 || count != 32 {
                    return fail("MPF MPEntry Tag 无效");
                }
                mp_entry_bytes = count;
                mp_entry_off = val_or_off;
            }
            other => return fail(format!("未知 MPF Tag 0x{other:04X}")),
        }
        pos += 12;
    }

    if pos + 4 > tiff.len() {
        return fail("MPF next_IFD 偏移被截断");
    }
    let next_ifd = u32::from_be_bytes([tiff[pos], tiff[pos + 1], tiff[pos + 2], tiff[pos + 3]]);
    if next_ifd != 0 || num_images != 2 || mp_entry_bytes != 32 {
        return fail("MPF IFD 结构校验失败");
    }
    if mp_entry_off != MPF_ENTRY_TIFF_OFFSET {
        return fail(format!(
            "MPF Tag 0xB002 偏移必须严格为 50，实际为 {mp_entry_off}"
        ));
    }
    let off = mp_entry_off as usize;
    if off + 32 > tiff.len() {
        return fail("MPF MPEntry 数组越界");
    }

    let read_entry = |at: usize| {
        (
            u32::from_be_bytes([tiff[at], tiff[at + 1], tiff[at + 2], tiff[at + 3]]),
            u32::from_be_bytes([tiff[at + 4], tiff[at + 5], tiff[at + 6], tiff[at + 7]]),
            u32::from_be_bytes([tiff[at + 8], tiff[at + 9], tiff[at + 10], tiff[at + 11]]),
            u16::from_be_bytes([tiff[at + 12], tiff[at + 13]]),
            u16::from_be_bytes([tiff[at + 14], tiff[at + 15]]),
        )
    };
    let (p_attr, p_sz, p_off, p_d1, p_d2) = read_entry(off);
    let (s_attr, s_sz, s_off, s_d1, s_d2) = read_entry(off + 16);

    if p_attr != 0x0003_0000 || p_off != 0 || p_d1 != 0 || p_d2 != 0 {
        return fail("MPF 主图条目属性无效");
    }
    if s_attr != 0 || s_d1 != 0 || s_d2 != 0 {
        return fail("MPF 副图条目属性无效");
    }
    if p_sz as usize != primary_eoi {
        return fail(format!(
            "MPF 主图长度不匹配：声明 {p_sz}，实际 {primary_eoi}"
        ));
    }
    if tiff_abs_offset + s_off as usize != primary_eoi {
        return fail("MPF 副图偏移未指向主图 EOI 之后");
    }
    if s_sz as usize != secondary_len {
        return fail(format!(
            "MPF 副图长度不匹配：声明 {s_sz}，实际 {secondary_len}"
        ));
    }

    Ok(mp_entry_off)
}

fn find_desc(root: &Element) -> Option<&Element> {
    let mut all = Vec::new();
    root.preorder(&mut all);
    all.into_iter()
        .find(|e| e.ns == RDF && e.local == "Description")
}

fn collect_container_items(desc: &Element) -> Vec<(Option<&str>, Option<&str>, Option<&str>)> {
    let mut all = Vec::new();
    desc.preorder(&mut all);
    all.into_iter()
        .filter(|e| e.ns == CONTAINER && e.local == "Item")
        .map(|e| {
            (
                e.get_attr(ITEM, "Semantic"),
                e.get_attr(ITEM, "Mime"),
                e.get_attr(ITEM, "Length"),
            )
        })
        .collect()
}

/// Strictly verify all Ultra HDR v1.1 + Skia + libultrahdr + CIPA DC-007 +
/// ISO/IEC 21496-1 (+ optional MotionPhoto) invariants on assembled bytes.
pub fn validate_ultrahdr(
    uhdr_bytes: &[u8],
    expect_motion_photo: bool,
    expected_orientation: Option<u16>,
    expected_scale_div: usize,
) -> Result<ValidationReport> {
    if expected_scale_div == 0 {
        return fail("expected_scale_div 必须 >= 1");
    }
    let primary = parse_jpeg_structure(uhdr_bytes)?;
    let p_eoi = primary.eoi_end;

    if primary.segments.first().map(|s| s.marker) != Some(0xE0) {
        return fail("主图首段必须为 APP0 JFIF");
    }
    let p_dqt_idx = primary
        .segments
        .iter()
        .position(|s| s.marker == 0xDB)
        .ok_or_else(|| crate::Error::new("主图缺少 DQT"))?;
    let p_sof_idx = primary
        .segments
        .iter()
        .position(|s| matches!(s.marker, 0xC0..=0xC2))
        .ok_or_else(|| crate::Error::new("主图缺少 SOF"))?;
    if p_dqt_idx >= p_sof_idx {
        return fail("主图 DQT 必须早于 SOF");
    }
    let dqt_off = primary.segments[p_dqt_idx].offset;

    let sec_tail = &uhdr_bytes[p_eoi..];
    if sec_tail.len() < 4 || sec_tail[0..2] != [0xFF, 0xD8] {
        return fail("副图 Gain Map 未以 JPEG SOI 开头");
    }
    let secondary = parse_jpeg_structure(sec_tail)?;
    let s_eoi = secondary.eoi_end;
    let trailing_bytes = &sec_tail[s_eoi..];

    let mut has_exif = false;
    let mut exif_no_embedded_jpeg = true;
    let mut out_orientation: Option<u16> = None;
    let mut primary_xmp: Option<&str> = None;
    let mut has_icc = false;
    let mut has_iso_primary = false;
    let mut mpf_before_dqt = false;
    let mut mp_entry_tiff_offset: Option<u32> = None;
    let mut p_w = 0usize;
    let mut p_h = 0usize;

    for seg in &primary.segments {
        let p = seg.payload(uhdr_bytes);
        if seg.marker == 0xE1 && p.starts_with(b"Exif\0\0") {
            has_exif = true;
            exif_no_embedded_jpeg = memchr::memmem::find(p, &[0xFF, 0xD8]).is_none()
                && memchr::memmem::find(p, &[0xFF, 0xD9]).is_none();
            out_orientation = read_exif_orientation(p);
        } else if seg.marker == 0xE1 && p.starts_with(XMP_NS) {
            primary_xmp = Some(
                std::str::from_utf8(&p[XMP_NS.len()..])
                    .map_err(|_| crate::Error::new("主图 XMP 不是有效 UTF-8"))?,
            );
        } else if seg.marker == 0xE2 && p.starts_with(ICC_SIG) {
            has_icc = true;
        } else if seg.marker == 0xE2 && p.starts_with(ISO_NS) {
            has_iso_primary = p[ISO_NS.len()..] == [0, 0, 0, 0];
        } else if seg.marker == 0xE2 && p.starts_with(MPF_SIG) {
            mpf_before_dqt = seg.offset < dqt_off;
            mp_entry_tiff_offset = Some(verify_mpf_ifd(p, seg.offset, p_eoi, s_eoi)?);
        } else if matches!(seg.marker, 0xC0..=0xC2) && p.len() >= 5 {
            p_h = u16::from_be_bytes([p[1], p[2]]) as usize;
            p_w = u16::from_be_bytes([p[3], p[4]]) as usize;
        }
    }

    if has_exif && !exif_no_embedded_jpeg {
        return fail("主图 EXIF 仍包含内嵌 JPEG 缩略图 (FF D8 / FF D9)");
    }
    if let Some(exp_ori) = expected_orientation {
        if out_orientation != Some(exp_ori) {
            return fail(format!(
                "EXIF Orientation 未保留：期望 {exp_ori}，实际 {out_orientation:?}"
            ));
        }
    }
    if !has_icc {
        return fail("主图缺少 sRGB ICC Profile");
    }
    if !has_iso_primary {
        return fail("主图缺少 ISO 21496-1 版本头");
    }
    if !mpf_before_dqt {
        return fail("MPF 段必须位于 DQT 之前");
    }
    let mp_entry_tiff_offset =
        mp_entry_tiff_offset.ok_or_else(|| crate::Error::new("主图缺少 MPF 段"))?;

    let primary_xmp = primary_xmp.ok_or_else(|| crate::Error::new("主图缺少 XMP"))?;
    if !primary_xmp.contains("<?xpacket") || !primary_xmp.contains("<?xpacket end=") {
        return fail("主图 XMP 缺少 <?xpacket?> 包装");
    }
    let p_root = pyxml::parse(primary_xmp.as_bytes())?;
    let p_desc =
        find_desc(&p_root).ok_or_else(|| crate::Error::new("主图 XMP 缺少 rdf:Description"))?;
    if p_desc.get_attr(HDR, "Version") != Some("1.0") {
        return fail("主图 XMP 缺少 hdrgm:Version=\"1.0\"");
    }
    let items = collect_container_items(p_desc);
    let semantics: Vec<Option<&str>> = items.iter().map(|i| i.0).collect();

    let gm_item = items
        .iter()
        .find(|i| i.0 == Some("GainMap"))
        .ok_or_else(|| crate::Error::new("主图 XMP Container:Directory 缺少 GainMap 项"))?;
    let xmp_gm_len: usize = gm_item
        .2
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| crate::Error::new("主图 XMP GainMap Item:Length 无效"))?;
    if xmp_gm_len != s_eoi {
        return fail(format!(
            "主图 XMP GainMap 长度不匹配：声明 {xmp_gm_len}，实际 {s_eoi}"
        ));
    }

    let mp_item = items.iter().find(|i| i.0 == Some("MotionPhoto"));
    let has_motion_photo = mp_item.is_some() || expect_motion_photo;
    let motion_photo_bytes = if has_motion_photo {
        let mp_item =
            mp_item.ok_or_else(|| crate::Error::new("缺少 MotionPhoto Container:Directory 项"))?;
        if semantics != [Some("Primary"), Some("GainMap"), Some("MotionPhoto")] {
            return fail("MotionPhoto 模式下 Container:Directory 顺序必须为 Primary -> GainMap -> MotionPhoto");
        }
        if mp_item.1 != Some("video/mp4") {
            return fail("MotionPhoto Item:Mime 必须为 video/mp4");
        }
        let xmp_mp_len: usize = mp_item
            .2
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| crate::Error::new("MotionPhoto Item:Length 无效"))?;
        if xmp_mp_len != trailing_bytes.len() || trailing_bytes.is_empty() {
            return fail("MotionPhoto 字节长度与 XMP 声明不匹配");
        }
        if p_desc.get_attr(CAMERA, "MotionPhoto") != Some("1")
            || p_desc.get_attr(CAMERA, "MotionPhotoVersion") != Some("1")
        {
            return fail("主图 XMP 缺少 GCamera:MotionPhoto=\"1\" 或 MotionPhotoVersion=\"1\"");
        }
        let (boxes, boxes_end) = parse_mp4_boxes(trailing_bytes);
        let has_ftyp = boxes.first().is_some_and(|b| &b.kind == b"ftyp");
        let has_moov = boxes.iter().any(|b| &b.kind == b"moov");
        let has_mdat = boxes.iter().any(|b| &b.kind == b"mdat");
        if !has_ftyp || !has_moov || !has_mdat || boxes_end != trailing_bytes.len() {
            return fail("MotionPhoto MP4 box 链不完整或未闭合至 EOF");
        }
        Some(trailing_bytes.len())
    } else {
        if semantics != [Some("Primary"), Some("GainMap")] {
            return fail("静态 Ultra HDR Container:Directory 必须为 Primary -> GainMap");
        }
        if !trailing_bytes.is_empty() {
            return fail(format!(
                "Secondary GainMap EOI 之后存在未预期尾字节 ({} B)",
                trailing_bytes.len()
            ));
        }
        None
    };

    // Secondary Gain Map JPEG checks (including strict DQT -> SOF0 -> DHT -> DRI order)
    if secondary.segments.first().map(|s| s.marker) != Some(0xE0) {
        return fail("副图首段必须为 APP0 JFIF");
    }
    let s_dqt_last = secondary
        .segments
        .iter()
        .rposition(|s| s.marker == 0xDB)
        .ok_or_else(|| crate::Error::new("副图缺少 DQT"))?;
    let s_sof_idx = secondary
        .segments
        .iter()
        .position(|s| s.marker == 0xC0)
        .ok_or_else(|| crate::Error::new("副图缺少 SOF0"))?;
    if s_dqt_last >= s_sof_idx {
        return fail("副图 DQT 必须全部位于 SOF0 之前");
    }
    if let Some(s_dht_first) = secondary.segments.iter().position(|s| s.marker == 0xC4) {
        if s_dht_first <= s_sof_idx {
            return fail("副图 DHT 必须位于 SOF0 之后");
        }
        if let Some(s_dri_first) = secondary.segments.iter().position(|s| s.marker == 0xDD) {
            let s_dht_last = secondary
                .segments
                .iter()
                .rposition(|s| s.marker == 0xC4)
                .unwrap();
            if s_dri_first <= s_dht_last {
                return fail("副图 DRI 必须位于 DHT 之后");
            }
        }
    }

    let mut sec_xmp: Option<&str> = None;
    let mut iso_decoded: Option<Iso21496Decoded> = None;
    let mut gm_w = 0usize;
    let mut gm_h = 0usize;
    let mut gm_components = 0u8;

    for seg in &secondary.segments {
        let p = seg.payload(sec_tail);
        if seg.marker == 0xE1 && p.starts_with(XMP_NS) {
            sec_xmp = Some(
                std::str::from_utf8(&p[XMP_NS.len()..])
                    .map_err(|_| crate::Error::new("副图 XMP 不是有效 UTF-8"))?,
            );
        } else if seg.marker == 0xE2 && p.starts_with(ISO_NS) {
            let ib = &p[ISO_NS.len()..];
            if ib.len() != 61 {
                return fail(format!(
                    "ISO 21496-1 副图元数据期望 61 字节，实际 {}",
                    ib.len()
                ));
            }
            let min_version = u16::from_be_bytes([ib[0], ib[1]]);
            let writer_version = u16::from_be_bytes([ib[2], ib[3]]);
            let flags = ib[4];
            let u32_be =
                |at: usize| u32::from_be_bytes([ib[at], ib[at + 1], ib[at + 2], ib[at + 3]]);
            let i32_be =
                |at: usize| i32::from_be_bytes([ib[at], ib[at + 1], ib[at + 2], ib[at + 3]]);
            let ah_n = u32_be(13);
            let ah_d = u32_be(17);
            let gmax_n = i32_be(29);
            let gmax_d = u32_be(33);
            let gam_n = u32_be(37);
            let gam_d = u32_be(41);
            let bo_n = i32_be(45);
            let bo_d = u32_be(49);
            let ao_n = i32_be(53);
            let ao_d = u32_be(57);
            if ah_d == 0 || gmax_d == 0 || gam_d == 0 || bo_d == 0 || ao_d == 0 {
                return fail("ISO 21496-1 存在零分母");
            }
            iso_decoded = Some(Iso21496Decoded {
                min_version,
                writer_version,
                flags,
                alternate_headroom_log2: f64::from(ah_n) / f64::from(ah_d),
                gain_map_max_log2: f64::from(gmax_n) / f64::from(gmax_d),
                gamma: f64::from(gam_n) / f64::from(gam_d),
                offset_sdr: f64::from(bo_n) / f64::from(bo_d),
                offset_hdr: f64::from(ao_n) / f64::from(ao_d),
            });
        } else if seg.marker == 0xC0 && p.len() >= 6 {
            gm_h = u16::from_be_bytes([p[1], p[2]]) as usize;
            gm_w = u16::from_be_bytes([p[3], p[4]]) as usize;
            gm_components = p[5];
        }
    }

    let sec_xmp = sec_xmp.ok_or_else(|| crate::Error::new("副图缺少 XMP"))?;
    if !sec_xmp.contains("<?xpacket") || !sec_xmp.contains("<?xpacket end=") {
        return fail("副图 XMP 缺少 <?xpacket?> 包装");
    }
    let s_root = pyxml::parse(sec_xmp.as_bytes())?;
    let s_desc =
        find_desc(&s_root).ok_or_else(|| crate::Error::new("副图 XMP 缺少 rdf:Description"))?;
    if s_desc.get_attr(HDR, "Version") != Some("1.0") {
        return fail("副图 XMP 缺少 hdrgm:Version=\"1.0\"");
    }
    let iso21496 = iso_decoded.ok_or_else(|| crate::Error::new("副图缺少 ISO 21496-1 元数据"))?;
    if let Some(xmp_off_sdr) = s_desc
        .get_attr(HDR, "OffsetSDR")
        .and_then(|s| s.parse::<f64>().ok())
    {
        if (xmp_off_sdr - iso21496.offset_sdr).abs() > 1e-4 {
            return fail("副图 XMP OffsetSDR 与 ISO 21496-1 不一致");
        }
    }
    if let Some(xmp_off_hdr) = s_desc
        .get_attr(HDR, "OffsetHDR")
        .and_then(|s| s.parse::<f64>().ok())
    {
        if (xmp_off_hdr - iso21496.offset_hdr).abs() > 1e-4 {
            return fail("副图 XMP OffsetHDR 与 ISO 21496-1 不一致");
        }
    }
    if gm_components != 1 {
        return fail(format!(
            "Gain Map 必须为单通道灰阶，实际 {gm_components} 通道"
        ));
    }
    let expected_gm_w = (p_w / expected_scale_div).max(1);
    let expected_gm_h = (p_h / expected_scale_div).max(1);
    if gm_w != expected_gm_w || gm_h != expected_gm_h {
        return fail(format!(
            "Gain Map 尺寸未与主图编码网格对齐：期望 {expected_gm_w}x{expected_gm_h}，实际 {gm_w}x{gm_h}"
        ));
    }

    Ok(ValidationReport {
        has_exif,
        exif_no_embedded_jpeg,
        exif_orientation: out_orientation,
        has_icc_profile: has_icc,
        has_iso21496_primary: has_iso_primary,
        mpf_before_dqt,
        mp_entry_tiff_offset,
        primary_dimensions: (p_w, p_h),
        gainmap_dimensions: (gm_w, gm_h),
        iso21496,
        motion_photo_bytes,
    })
}
