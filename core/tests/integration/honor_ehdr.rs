//! Synthetic protocol, algorithm, 5-constraint, and engine-integration tests
//! for Honor proprietary EHDR -> Universal Ultra HDR conversion.
//! Zero private sample photos are stored in the repository; the ignored
//! end-to-end test reads local fixtures only via `HONOR_EHDR_FIXTURE_DIR`.

use crate::engine_support;
use engine_support::Dir;
use momentstays_core::engine::hdr::honor::profile;
use momentstays_core::engine::{
    batch, hdr as engine_hdr, live::honor_to_google, options::ConversionOptions, output,
    static_hdr, Gray, Native, NoNative, Rgba, StopToken,
};
use momentstays_core::honor_ehdr::{
    self, compute_gain_map, compute_gain_map_from_luma, compute_ultrahdr_params,
    generate_iso21496_secondary_payload, generate_mpf_payload, package_secondary_gainmap_jpeg,
    parse_hihonor_extinfo, parse_honor_ehdr, parse_jpeg_structure, read_exif_orientation,
    strip_exif_thumbnail, track1_log_gain, track2_linear_gain, unmask_obfuscated_luma_jpeg,
    validate_ultrahdr, AdrcSource, ExtInfoOutcome, GainMapTrack, Options, CALIBRATED_OFFSET,
    EHDR_CALIBRATION_MAGIC, EXTINFO_MAGIC, MPF_ENTRY_TIFF_OFFSET, TRACK1_STOPS,
};
use momentstays_core::{format, jpeg, pyjpeg, tiff, xmp, Result};

/// Build a minimal valid JPEG with configurable segments and explicit frame table ordering.
fn synthetic_jpeg(
    w: u16,
    h: u16,
    channels: u8,
    segments: &[Vec<u8>],
    sof_before_dqt: bool,
) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    for seg in segments {
        out.extend_from_slice(seg);
    }
    let dqt = pyjpeg::app(0xDB, &[0u8; 65]).unwrap();
    let mut sof_payload = vec![8];
    sof_payload.extend_from_slice(&h.to_be_bytes());
    sof_payload.extend_from_slice(&w.to_be_bytes());
    sof_payload.push(channels);
    for i in 0..channels {
        sof_payload.extend_from_slice(&[i + 1, 0x11, 0]);
    }
    let sof = pyjpeg::app(0xC0, &sof_payload).unwrap();
    let dht = pyjpeg::app(
        0xC4,
        &[0u8, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    )
    .unwrap();
    let dri = pyjpeg::app(0xDD, &16u16.to_be_bytes()).unwrap();
    if sof_before_dqt {
        // Mimic Apple ImageIO non-standard order (SOF0 before DQT, DRI before DHT).
        out.extend_from_slice(&sof);
        out.extend_from_slice(&dqt);
        out.extend_from_slice(&dri);
        out.extend_from_slice(&dht);
    } else {
        out.extend_from_slice(&dqt);
        out.extend_from_slice(&sof);
        out.extend_from_slice(&dht);
        out.extend_from_slice(&dri);
    }
    // SOS header + 2 entropy bytes + EOI
    let mut sos_body = vec![channels];
    for i in 0..channels {
        sos_body.extend_from_slice(&[i + 1, 0x00]);
    }
    sos_body.extend_from_slice(&[0x00, 0x3F, 0x00]);
    out.extend_from_slice(&pyjpeg::app(0xDA, &sos_body).unwrap());
    out.extend_from_slice(&[0x12, 0x34, 0xFF, 0xD9]);
    out
}

/// Build an EXIF payload with Make="HONOR", Model="ELP-AN00", Orientation,
/// GPSIFD pointer, and an IFD1 embedded JPEG thumbnail (`FF D8 ... FF D9`).
fn build_exif_with_ifd1_thumbnail(orientation: u16, reordered_ifd1_first: bool) -> Vec<u8> {
    let thumb_jpeg = [0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x04, 0x00, 0x01, 0xFF, 0xD9];
    let mut tiff = b"II*\0".to_vec();
    if !reordered_ifd1_first {
        // Standard camera layout: Header(8) -> IFD0 -> Make/Model -> GPSIFD -> IFD1 -> thumb
        tiff.extend_from_slice(&8u32.to_le_bytes());
        // IFD0 has 4 tags: 0x010F Make, 0x0110 Model, 0x0112 Orientation, 0x8825 GPSIFD
        // Size of IFD0 = 2 + 4*12 + 4 = 54 -> ends at 8 + 54 = 62
        let make_off = 62usize; // "HONOR\0" (6 B)
        let model_off = make_off + 6; // "ELP-AN00\0" (9 B) -> ends at 77, pad to 78
        let gps_off = 78usize; // GPSIFD: 1 entry (2 + 12 + 4 = 18 B) -> ends at 96
        let ifd1_off = 96usize; // IFD1: 2 entries (0x0201, 0x0202) = 2 + 24 + 4 = 30 B -> ends at 126
        let thumb_off = 126usize;

        tiff.extend_from_slice(&tiff::serialize(
            true,
            &[
                tiff::entry(true, 0x010F, 2, 6, make_off),
                tiff::entry(true, 0x0110, 2, 9, model_off),
                tiff::entry(true, 0x0112, 3, 1, usize::from(orientation)),
                tiff::entry(true, 0x8825, 4, 1, gps_off),
            ],
            ifd1_off,
        ));
        assert_eq!(tiff.len(), make_off);
        tiff.extend_from_slice(b"HONOR\0ELP-AN00\0\0");
        assert_eq!(tiff.len(), gps_off);
        // Minimal GPSIFD with GPSVersionID tag 0x0000 = 2.2.0.0
        tiff.extend_from_slice(&tiff::serialize(
            true,
            &[tiff::entry(true, 0x0000, 1, 4, 0x0000_0202)],
            0,
        ));
        assert_eq!(tiff.len(), ifd1_off);
        tiff.extend_from_slice(&tiff::serialize(
            true,
            &[
                tiff::entry(true, 0x0201, 4, 1, thumb_off),
                tiff::entry(true, 0x0202, 4, 1, thumb_jpeg.len()),
            ],
            0,
        ));
        assert_eq!(tiff.len(), thumb_off);
        tiff.extend_from_slice(&thumb_jpeg);
    } else {
        // Reordered TIFF: IFD1 + thumbnail live BEFORE IFD0 (fallback path).
        let ifd1_off = 8usize;
        let thumb_off = ifd1_off + 2 + 24 + 4; // 38
        let ifd0_off = thumb_off + thumb_jpeg.len(); // 48
        let make_off = ifd0_off + 2 + 36 + 4; // 90
        let model_off = make_off + 6;
        tiff.extend_from_slice(&(ifd0_off as u32).to_le_bytes());
        assert_eq!(tiff.len(), ifd1_off);
        tiff.extend_from_slice(&tiff::serialize(
            true,
            &[
                tiff::entry(true, 0x0201, 4, 1, thumb_off),
                tiff::entry(true, 0x0202, 4, 1, thumb_jpeg.len()),
            ],
            0,
        ));
        assert_eq!(tiff.len(), thumb_off);
        tiff.extend_from_slice(&thumb_jpeg);
        assert_eq!(tiff.len(), ifd0_off);
        tiff.extend_from_slice(&tiff::serialize(
            true,
            &[
                tiff::entry(true, 0x010F, 2, 6, make_off),
                tiff::entry(true, 0x0110, 2, 9, model_off),
                tiff::entry(true, 0x0112, 3, 1, usize::from(orientation)),
            ],
            ifd1_off,
        ));
        assert_eq!(tiff.len(), make_off);
        tiff.extend_from_slice(b"HONOR\0ELP-AN00\0");
    }

    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(&tiff);
    payload
}

fn build_app7(adrc_gain: f32) -> Vec<u8> {
    let mut payload = vec![0u8; 400];
    payload[332..336].copy_from_slice(&adrc_gain.to_le_bytes());
    pyjpeg::app(0xE7, &payload).unwrap()
}

fn build_app9(q12_start: u32, knee_idx: usize) -> Vec<u8> {
    let mut payload = vec![0u8; 64];
    // Tag 0x00 pipeline string
    payload.extend_from_slice(b"\x00\xe9\xff\x00");
    let pipe = b"AiRawV2PpAlgo,500 ms;DetailEnhancePpAlgo,5 ms;\0";
    payload.extend_from_slice(&(pipe.len() as u32).to_le_bytes());
    payload.extend_from_slice(pipe);
    // Tag 0x3a block (2121 bytes from marker)
    let mut block = vec![0u8; 2121];
    block[0..3].copy_from_slice(b"\x3a\xe9\xff");
    block[3..7].copy_from_slice(&2146u32.to_le_bytes());
    for i in 0..256usize {
        let v = if i < knee_idx {
            q12_start
        } else {
            let t = (i - knee_idx) as f64 / (255 - knee_idx).max(1) as f64;
            ((q12_start as f64) * (1.0 - t) + 4096.0 * t).round() as u32
        };
        let at = 1045 + i * 4;
        block[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    let ccm: [f32; 9] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    for (i, &c) in ccm.iter().enumerate() {
        let at = 2085 + i * 4;
        block[at..at + 4].copy_from_slice(&c.to_le_bytes());
    }
    payload.extend_from_slice(&block);
    pyjpeg::app(0xE9, &payload).unwrap()
}

fn build_ehdren_block(
    enabled: bool,
    lux_index: u32,
    ehdr_weight: u32,
    adrc_x1000: u32,
) -> [u8; 128] {
    let mut h = [0u8; 128];
    h[0..4].copy_from_slice(&0x0102u32.to_le_bytes());
    h[4..8].copy_from_slice(&(if enabled { 0x0101u32 } else { 0x0100u32 }).to_le_bytes());
    h[8] = 1;
    h[9] = 2;
    h[10..12].copy_from_slice(&370u16.to_le_bytes());
    h[12..16].copy_from_slice(&100u32.to_le_bytes());
    h[16..20].copy_from_slice(&262u32.to_le_bytes());
    h[20..24].copy_from_slice(&100u32.to_le_bytes());
    h[24..28].copy_from_slice(&EHDR_CALIBRATION_MAGIC.to_le_bytes());
    h[28..32].copy_from_slice(&lux_index.to_le_bytes());
    h[32..36].copy_from_slice(&ehdr_weight.to_le_bytes());
    h[84..88].copy_from_slice(&adrc_x1000.to_le_bytes());
    h
}

fn build_extinfo_single(ehdren: &[u8; 128]) -> Vec<u8> {
    // Include CDRDATA prefix so crate::hdr::honor_ehdr also recognizes it!
    let mut t = vec![0u8; 32];
    t[0..4].copy_from_slice(&16u32.to_le_bytes());
    t.extend_from_slice(&32u32.to_le_bytes());
    t.extend_from_slice(b"CDRDATA\0");
    t.extend_from_slice(ehdren);
    t.extend_from_slice(&128u32.to_le_bytes());
    t.extend_from_slice(&132u32.to_le_bytes());
    let mut tag = [0u8; 21];
    tag[..14].copy_from_slice(b"HiHonor_EhdrEn");
    t.extend_from_slice(&tag);
    t.extend_from_slice(&1u32.to_le_bytes());
    t.extend_from_slice(EXTINFO_MAGIC);
    t
}

fn build_synthetic_honor_ehdr(
    w: u16,
    h: u16,
    orientation: Option<u16>,
    adrc_gain: Option<f32>,
    include_app9: bool,
    enabled: bool,
) -> Vec<u8> {
    let mut segs = Vec::new();
    if let Some(ori) = orientation {
        let exif = build_exif_with_ifd1_thumbnail(ori, false);
        segs.push(pyjpeg::app(0xE1, &exif).unwrap());
    }
    if let Some(adrc) = adrc_gain {
        segs.push(build_app7(adrc));
    }
    if include_app9 {
        segs.push(build_app9(4473, 176));
    }
    let mut jpg = synthetic_jpeg(w, h, 3, &segs, false);
    let ehdren = build_ehdren_block(enabled, 183, 70, 1194);
    jpg.extend_from_slice(&build_extinfo_single(&ehdren));
    jpg
}

/// Synthetic Native codec that mimics Apple ImageIO's non-standard SOF0-before-DQT
/// output on `encode_gray_jpeg` so we prove `package_secondary_gainmap_jpeg` fixes it!
struct SyntheticCodec {
    emit_sof_before_dqt: bool,
}

impl Native for SyntheticCodec {
    fn image_decodes(&self, data: &[u8]) -> Option<bool> {
        Some(parse_jpeg_structure(data).is_ok())
    }
    fn srgb_icc(&self) -> Result<Vec<u8>> {
        Ok(b"synthetic-srgb-icc-profile-v2".to_vec())
    }
    fn decode_srgb_jpeg(&self, jpeg_bytes: &[u8]) -> Result<Option<Rgba>> {
        let parsed = parse_jpeg_structure(jpeg_bytes)?;
        let sof = parsed
            .segments
            .iter()
            .find(|s| matches!(s.marker, 0xC0..=0xC2))
            .unwrap();
        let p = sof.payload(jpeg_bytes);
        let h = u16::from_be_bytes([p[1], p[2]]) as usize;
        let w = u16::from_be_bytes([p[3], p[4]]) as usize;
        // Deterministic rich synthetic scene: dark shadow strip, azure blue sky band,
        // warm golden highlights, and fine textured checkerboard edges.
        let mut pixels = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let (r, g, b) = if y < h / 4 {
                    (20, 20, 20) // deep shadow
                } else if y < h / 2 {
                    (40, 110, 220) // clear azure blue sky
                } else if y < (3 * h) / 4 {
                    (245, 205, 70) // warm sunlit golden foliage
                } else if (x + y) % 2 == 0 {
                    (230, 220, 200) // crisp highlight edge
                } else {
                    (110, 105, 95)
                };
                let off = (y * w + x) * 4;
                pixels[off..off + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
        Ok(Some(Rgba {
            width: w,
            height: h,
            stride: w * 4,
            pixels,
        }))
    }
    fn decode_gray_jpeg(&self, jpeg_bytes: &[u8]) -> Result<Option<Gray>> {
        let parsed = parse_jpeg_structure(jpeg_bytes)?;
        let sof = parsed
            .segments
            .iter()
            .find(|s| matches!(s.marker, 0xC0..=0xC2))
            .unwrap();
        let p = sof.payload(jpeg_bytes);
        let h = u16::from_be_bytes([p[1], p[2]]) as usize;
        let w = u16::from_be_bytes([p[3], p[4]]) as usize;
        let mut pixels = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                // Smooth ramp across [0..=255] covering both L<=141 and L>141 shoulder.
                pixels[y * w + x] = (((x + y * w) * 255) / (w * h).saturating_sub(1).max(1)) as u8;
            }
        }
        Ok(Some(Gray {
            width: w,
            height: h,
            stride: w,
            pixels,
        }))
    }
    fn encode_gray_jpeg(&self, im: &Gray, quality: f64) -> Result<Vec<u8>> {
        assert!(quality > 0.0 && quality <= 1.0);
        assert_eq!(im.pixels.len(), im.stride * im.height);
        Ok(synthetic_jpeg(
            im.width as u16,
            im.height as u16,
            1,
            &[],
            self.emit_sof_before_dqt,
        ))
    }
}

// =========================================================================
// Constraint #1: MPF Tag 0xB002 offset MUST be strictly 50 (relative to MM\0*)
// =========================================================================

#[test]
fn constraint_1_mpf_tag_b002_offset_is_strictly_50() {
    let payload = generate_mpf_payload(5000, 0, 1200, 4900);
    assert_eq!(payload.len(), 86);
    assert_eq!(&payload[0..4], b"MPF\0");
    let tiff = &payload[4..];
    assert_eq!(&tiff[0..4], b"MM\0*");
    // Tag 0xB002 starts at TIFF offset 34: tag(2) + type(2) + count(4) + offset(4)
    assert_eq!(u16::from_be_bytes([tiff[34], tiff[35]]), 0xB002);
    let offset_val = u32::from_be_bytes([tiff[42], tiff[43], tiff[44], tiff[45]]);
    assert_eq!(offset_val, 50);
    assert_eq!(offset_val, MPF_ENTRY_TIFF_OFFSET);
    // Entry 0 actually begins at TIFF offset 50 with Primary attr 0x00030000
    assert_eq!(
        u32::from_be_bytes([tiff[50], tiff[51], tiff[52], tiff[53]]),
        0x0003_0000
    );

    // End-to-end conversion verifies offset == 50 and rejects corrupted offset == 46.
    let src = build_synthetic_honor_ehdr(32, 24, Some(1), Some(1.194052), true, true);
    let codec = SyntheticCodec {
        emit_sof_before_dqt: true,
    };
    let out = honor_ehdr::convert(&codec, &src).unwrap();
    assert_eq!(out.validation.mp_entry_tiff_offset, 50);
    assert!(out.validation.mpf_before_dqt);

    // Tamper Tag 0xB002 offset from 50 -> 46 (the exact historical bug from README §5.1)
    let mut bad = out.bytes.clone();
    let mpf_at = bad
        .windows(4)
        .position(|w| w == b"MPF\0")
        .expect("MPF present");
    let tiff_at = mpf_at + 4;
    assert_eq!(
        u32::from_be_bytes(bad[tiff_at + 42..tiff_at + 46].try_into().unwrap()),
        50
    );
    bad[tiff_at + 42..tiff_at + 46].copy_from_slice(&46u32.to_be_bytes());
    let err = validate_ultrahdr(&bad, false, Some(1), 1).unwrap_err();
    assert!(
        err.0.contains("50"),
        "expected validator to reject offset 46, got: {}",
        err.0
    );
}

// =========================================================================
// Constraint #2: Gain Map JPEG MUST satisfy DQT -> SOF0 -> DHT -> DRI -> SOS
// =========================================================================

#[test]
fn constraint_2_gainmap_table_order_reordered_from_imageio_sof_first() {
    let raw_nonstandard = synthetic_jpeg(32, 24, 1, &[], true);
    let raw_parsed = parse_jpeg_structure(&raw_nonstandard).unwrap();
    let raw_markers: Vec<u8> = raw_parsed.segments.iter().map(|s| s.marker).collect();
    assert_eq!(raw_markers, vec![0xC0, 0xDB, 0xDD, 0xC4]);

    let src = build_synthetic_honor_ehdr(32, 24, Some(1), Some(1.304773), true, true);
    let meta = parse_honor_ehdr(&src, false).unwrap().unwrap();
    let params = compute_ultrahdr_params(&meta);

    let packaged = package_secondary_gainmap_jpeg(&raw_nonstandard, &params).unwrap();
    let parsed = parse_jpeg_structure(&packaged).unwrap();
    let table_markers: Vec<u8> = parsed
        .segments
        .iter()
        .filter(|s| !(0xE0..=0xEF).contains(&s.marker))
        .map(|s| s.marker)
        .collect();
    assert_eq!(table_markers, vec![0xDB, 0xC0, 0xC4, 0xDD]);

    // Validator must reject a Secondary JPEG where SOF0 precedes DQT.
    let codec = SyntheticCodec {
        emit_sof_before_dqt: true,
    };
    let out = honor_ehdr::convert(&codec, &src).unwrap();
    assert!(validate_ultrahdr(&out.bytes, false, Some(1), 1).is_ok());

    let p_eoi = parse_jpeg_structure(&out.bytes).unwrap().eoi_end;
    let mut bad = out.bytes.clone();
    let sec = &bad[p_eoi..];
    let sec_parsed = parse_jpeg_structure(sec).unwrap();
    let dqt = sec_parsed
        .segments
        .iter()
        .find(|s| s.marker == 0xDB)
        .unwrap();
    let sof = sec_parsed
        .segments
        .iter()
        .find(|s| s.marker == 0xC0)
        .unwrap();
    let dqt_bytes = sec[dqt.offset..dqt.payload.end].to_vec();
    let sof_bytes = sec[sof.offset..sof.payload.end].to_vec();
    // Swap DQT and SOF0 in-place (preserving total byte length so MPF/XMP stay valid)
    let start = p_eoi + dqt.offset;
    bad[start..start + sof_bytes.len()].copy_from_slice(&sof_bytes);
    bad[start + sof_bytes.len()..start + sof_bytes.len() + dqt_bytes.len()]
        .copy_from_slice(&dqt_bytes);
    assert!(validate_ultrahdr(&bad, false, Some(1), 1).is_err());
}

// =========================================================================
// Constraint #3: Strip EXIF IFD1 thumbnail while keeping camera/GPS/Orientation
// =========================================================================

#[test]
fn constraint_3_exif_ifd1_thumbnail_stripped_preserving_camera_gps_and_orientation() {
    for reordered in [false, true] {
        for ori in [1u16, 3, 6, 8] {
            let exif = build_exif_with_ifd1_thumbnail(ori, reordered);
            assert!(
                exif.windows(2).any(|w| w == [0xFF, 0xD8]),
                "fixture should contain embedded IFD1 thumbnail"
            );
            let stripped = strip_exif_thumbnail(&exif);
            assert!(
                !stripped.windows(2).any(|w| w == [0xFF, 0xD8]),
                "stripped EXIF must not contain FF D8 (reordered={reordered})"
            );
            assert!(
                !stripped.windows(2).any(|w| w == [0xFF, 0xD9]),
                "stripped EXIF must not contain FF D9 (reordered={reordered})"
            );
            assert_eq!(read_exif_orientation(&stripped), Some(ori));
            // Verify TIFF parses cleanly, next_IFD is 0, Make/Model/GPS intact
            let t = tiff::Tiff::new(&stripped[6..]).unwrap();
            let (fields, next_ifd) = t.root().unwrap();
            assert_eq!(next_ifd, 0);
            let make = tiff::find(&fields, 0x010F).unwrap();
            let make_off = make.offset(t.little).unwrap();
            assert_eq!(&t.data[make_off..make_off + 6], b"HONOR\0");
            let model = tiff::find(&fields, 0x0110).unwrap();
            let model_off = model.offset(t.little).unwrap();
            assert_eq!(&t.data[model_off..model_off + 9], b"ELP-AN00\0");
            if !reordered {
                let gps_ptr = tiff::find(&fields, 0x8825).unwrap();
                let (gps_fields, _) = t.directory(gps_ptr.offset(t.little).unwrap()).unwrap();
                assert!(tiff::find(&gps_fields, 0x0000).is_some());
            }
        }
    }

    // End-to-end check with rotated Orientation = 6: thumbnail stripped, Orientation=6 kept,
    // Gain Map stays 1:1 aligned to unrotated coded grid (32x24, NOT swapped 24x32).
    let src = build_synthetic_honor_ehdr(32, 24, Some(6), Some(1.194052), true, true);
    let codec = SyntheticCodec {
        emit_sof_before_dqt: true,
    };
    let out = honor_ehdr::convert(&codec, &src).unwrap();
    assert!(out.validation.has_exif);
    assert!(out.validation.exif_no_embedded_jpeg);
    assert_eq!(out.validation.exif_orientation, Some(6));
    assert_eq!(out.validation.primary_dimensions, (32, 24));
    assert_eq!(out.validation.gainmap_dimensions, (32, 24));
}

// =========================================================================
// Constraint #4: Primary & Secondary XMP MUST preserve <?xpacket?> wrapper
// =========================================================================

#[test]
fn constraint_4_xmp_preserves_xpacket_wrapper_and_parses_cleanly() {
    let src = build_synthetic_honor_ehdr(32, 24, Some(1), Some(3.167025), true, true);
    let codec = SyntheticCodec {
        emit_sof_before_dqt: false,
    };
    let out = honor_ehdr::convert(&codec, &src).unwrap();

    // Primary XMP
    let p_packets = xmp::packets(&out.bytes).unwrap();
    assert_eq!(p_packets.len(), 1);
    assert!(p_packets[0].xml.starts_with("<?xpacket begin="));
    assert!(p_packets[0].xml.ends_with("<?xpacket end=\"w\"?>"));
    assert_eq!(p_packets[0].values(xmp::HDR, "Version"), vec!["1.0"]);

    // Secondary XMP
    let aux = jpeg::auxiliary(&out.bytes).unwrap();
    assert_eq!(aux.len(), 2);
    let sec_bytes = &out.bytes[aux[1].clone()];
    let s_packets = xmp::packets(sec_bytes).unwrap();
    assert_eq!(s_packets.len(), 1);
    assert!(s_packets[0].xml.starts_with("<?xpacket begin="));
    assert!(s_packets[0].xml.ends_with("<?xpacket end=\"w\"?>"));
    assert_eq!(s_packets[0].values(xmp::HDR, "Version"), vec!["1.0"]);
    assert_eq!(
        s_packets[0].values(xmp::HDR, "BaseRenditionIsHDR"),
        vec!["False"]
    );

    // Validator must reject XMP whose <?xpacket?> wrapper has been stripped.
    let mut no_xpacket = out.bytes.clone();
    let needle = b"<?xpacket";
    let mut pos = 0;
    while let Some(rel) = no_xpacket[pos..]
        .windows(needle.len())
        .position(|w| w == needle)
    {
        let at = pos + rel;
        // Overwrite processing instruction with XML comment of same byte length
        no_xpacket[at..at + 9].copy_from_slice(b"<!--xpack");
        if let Some(end_rel) = no_xpacket[at + 9..].windows(2).position(|w| w == b"?>") {
            let end = at + 9 + end_rel;
            no_xpacket[end - 1..end + 2].copy_from_slice(b"-->");
        }
        pos = at + 9;
    }
    assert!(validate_ultrahdr(&no_xpacket, false, Some(1), 1).is_err());
}

// =========================================================================
// Constraint #5: 1:1 full-res Gain Map + calibrated tone curve + IGN dither
// =========================================================================

#[test]
fn constraint_5_full_res_gainmap_calibrated_curve_and_ign_dither() {
    let opts = Options::default();
    assert_eq!(opts.scale_div, 1, "default must be 1:1 full resolution");

    let w = 40usize;
    let h = 40usize;
    let mut pixels = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let (r, g, b) = if y < 10 {
                (18, 18, 18) // dark shadow
            } else if y < 20 {
                (128, 128, 128) // midtone
            } else if y < 30 {
                (200, 200, 200) // bright
            } else {
                (252, 252, 252) // highlight
            };
            let off = (y * w + x) * 4;
            pixels[off..off + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    let rgba = Rgba {
        width: w,
        height: h,
        stride: w * 4,
        pixels,
    };
    let lut = [4096u32; 256];
    let src = build_synthetic_honor_ehdr(w as u16, h as u16, None, Some(1.8), true, true);
    let meta = parse_honor_ehdr(&src, false).unwrap().unwrap();
    let params = compute_ultrahdr_params(&meta);
    assert_eq!(params.track, GainMapTrack::ToneCurveLive);

    let (gm, stats) = compute_gain_map(&rgba, &lut, &params, 1).unwrap();
    assert_eq!(
        (gm.width, gm.height),
        (w, h),
        "1:1 full resolution required"
    );
    assert_eq!((stats.gm_width, stats.gm_height), (w, h));

    let px = &gm.pixels;
    let band_mean = |y0: usize, y1: usize| -> f64 {
        (y0..y1)
            .flat_map(|y| (2..38).map(move |x| f64::from(px[y * w + x])))
            .sum::<f64>()
            / (((y1 - y0) * 36) as f64)
    };
    let dark_m = band_mean(2, 8);
    let mid_m = band_mean(12, 18);
    let bright_m = band_mean(22, 28);
    let hi_m = band_mean(32, 38);

    // Track 2 live curve: G(0)=1.267 (0.3414 EV -> ~149/255) .. G(1)=1.50 (0.5850 EV -> 255/255)
    assert!(
        (dark_m - 149.0).abs() < 3.0,
        "dark band should match ~1.267x floor, got {dark_m:.2}"
    );
    assert!(
        dark_m < mid_m && mid_m < bright_m && bright_m < hi_m,
        "gain curve must increase monotonically ({dark_m:.1} < {mid_m:.1} < {bright_m:.1} < {hi_m:.1})"
    );
    assert!(
        hi_m > 248.0,
        "highlight band should approach 1.50x ceiling, got {hi_m:.2}"
    );

    // Sub-LSB IGN dithering produces subtle ±1 variation across a flat mid-bright field
    let flat_rgba = Rgba {
        width: 32,
        height: 32,
        stride: 32 * 4,
        pixels: [180u8, 180, 180, 255].repeat(32 * 32),
    };
    let (flat_gm, _) = compute_gain_map(&flat_rgba, &lut, &params, 1).unwrap();
    let min_v = *flat_gm.pixels.iter().min().unwrap();
    let max_v = *flat_gm.pixels.iter().max().unwrap();
    assert!(
        max_v.saturating_sub(min_v) <= 1,
        "sub-LSB IGN dithering on flat patch should vary by at most 1 LSB (min={min_v}, max={max_v})"
    );
}

// =========================================================================
// Multi-entry HiHonor_ExtInfo, ISP safe fallback vs strict mode, params formula
// =========================================================================

#[test]
fn multi_entry_extinfo_and_isp_fallback_vs_strict_mode() {
    let ehdren = build_ehdren_block(true, 195, 82, 1304);
    let dummy_other = vec![0xAAu8; 40];

    // Build a 2-entry HiHonor_ExtInfo table: [entry0 = OtherTag(40B), entry1 = HiHonor_EhdrEn(128B)]
    // Packed contiguously before table_start: [dummy_other(40B)][ehdren(128B)][entry0(29B)][entry1(29B)][count=2][magic]
    let mut ext = Vec::new();
    ext.extend_from_slice(&dummy_other);
    ext.extend_from_slice(&ehdren);
    let table_start = ext.len();
    // entry 0: OtherTag
    ext.extend_from_slice(&40u32.to_le_bytes());
    ext.extend_from_slice(&((table_start + 4) as u32).to_le_bytes());
    let mut tag0 = [0u8; 21];
    tag0[..8].copy_from_slice(b"OtherTag");
    ext.extend_from_slice(&tag0);
    // entry 1: HiHonor_EhdrEn at entry_pos = table_start + 29
    let entry1_pos = ext.len();
    let ehdren_start = 40usize;
    let entry1_off = (entry1_pos + 4 - ehdren_start) as u32;
    ext.extend_from_slice(&128u32.to_le_bytes());
    ext.extend_from_slice(&entry1_off.to_le_bytes());
    let mut tag1 = [0u8; 21];
    tag1[..14].copy_from_slice(b"HiHonor_EhdrEn");
    ext.extend_from_slice(&tag1);
    ext.extend_from_slice(&2u32.to_le_bytes());
    ext.extend_from_slice(EXTINFO_MAGIC);

    match parse_hihonor_extinfo(&ext) {
        ExtInfoOutcome::Found(block) => {
            assert_eq!(block.entry_count, 2);
            assert_eq!(block.entries.len(), 2);
            assert!(block.enabled);
            assert_eq!(block.lux_index, 195);
            assert_eq!(block.ehdr_weight, 82);
            assert_eq!(block.adrc_x1000, 1304);
            assert_eq!(block.calibration_magic, EHDR_CALIBRATION_MAGIC);
        }
        other => panic!("expected Found for 2-entry ExtInfo, got {other:?}"),
    }

    // Disabled E-HDR returns Ok(None)
    let disabled = build_synthetic_honor_ehdr(32, 24, Some(1), Some(1.2), true, false);
    assert!(parse_honor_ehdr(&disabled, false).unwrap().is_none());

    // Missing APP7 & APP9: non-strict falls back safely with 2 warnings; strict fails!
    let no_isp = build_synthetic_honor_ehdr(32, 24, Some(1), None, false, true);
    assert!(parse_honor_ehdr(&no_isp, true).is_err());
    let meta = parse_honor_ehdr(&no_isp, false).unwrap().unwrap();
    assert_eq!(meta.app7_adrc_source, AdrcSource::EhdrEnQuantizedFallback);
    assert!((meta.app7_adrc_gain - 1.194).abs() < 1e-6);
    assert!(!meta.app9_tag3a_present);
    assert_eq!(meta.lut256, [4096u32; 256]);
    assert_eq!(meta.warnings.len(), 2);

    // Formula verification for Track 2 non-portrait (live):
    // GainMapMax = log2(1.50), base_gain = 1.267, OffsetSDR = OffsetHDR = 0.0001
    let full = build_synthetic_honor_ehdr(32, 24, Some(1), Some(1.194052), true, true);
    let m = parse_honor_ehdr(&full, true).unwrap().unwrap();
    let p = compute_ultrahdr_params(&m);
    assert_eq!(p.track, GainMapTrack::ToneCurveLive);
    assert!((p.base_gain_linear - 1.267).abs() < 1e-6);
    assert!((p.max_content_boost_linear - 1.50).abs() < 1e-6);
    assert!((p.gain_map_max_log2 - 1.50_f64.log2()).abs() < 1e-6);
    assert_eq!(p.offset_sdr, CALIBRATED_OFFSET);
    assert_eq!(p.offset_hdr, CALIBRATED_OFFSET);
}

// =========================================================================
// 3-part MotionPhoto + Ultra HDR container & format::parse compatibility
// =========================================================================

#[test]
fn preserve_motion_photo_builds_valid_three_part_container() {
    use base64::Engine;
    let video_b64 = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures-samples/real.mp4.b64");
    let mp4 = base64::engine::general_purpose::STANDARD
        .decode(std::fs::read_to_string(video_b64).unwrap().trim_ascii())
        .unwrap();

    let mut live_ehdr = build_synthetic_honor_ehdr(32, 24, Some(1), Some(1.194052), true, true);
    live_ehdr.extend_from_slice(&mp4);
    // Append Honor 60-byte LIVE_ footer (must be stripped in clean MotionPhoto output)
    let footer = format!(
        "{:<20}{:<20}{:<20}",
        "v2_f2",
        "33:1000",
        format!("LIVE_{}", mp4.len() + 20)
    );
    assert_eq!(footer.len(), 60);
    live_ehdr.extend_from_slice(footer.as_bytes());

    let codec = SyntheticCodec {
        emit_sof_before_dqt: true,
    };
    let opts = Options {
        preserve_motion_photo: true,
        motion_photo_timestamp_us: 800_000,
        ..Options::default()
    };
    let out = honor_ehdr::convert_with_options(&codec, &live_ehdr, &opts).unwrap();
    assert!(out.motion_photo_preserved);
    assert_eq!(out.validation.motion_photo_bytes, Some(mp4.len()));
    assert!(validate_ultrahdr(&out.bytes, true, Some(1), 1).is_ok());

    // MomentStays' own MotionPhoto parser must recognize the 3-part Ultra HDR output!
    let parsed = format::parse(&out.bytes).unwrap();
    assert_eq!(parsed.format, "google-compatible");
    assert!(parsed.ultra);
    assert_eq!(parsed.timestamp, Some(800_000));
    assert_eq!(parsed.video(&out.bytes), mp4.as_slice());
}

// =========================================================================
// engine::hdr, static_hdr, and live-photo integration (independent honor_ehdr switch)
// =========================================================================

#[test]
fn engine_hdr_and_static_hdr_respect_independent_honor_ehdr_switch() {
    let src = build_synthetic_honor_ehdr(32, 24, Some(6), Some(1.304773), true, true);
    let codec = SyntheticCodec {
        emit_sof_before_dqt: true,
    };

    // Default (try_honor_ehdr = false, try_private_hdr = false): untouched, private extension preserved.
    let off = engine_hdr::process(
        &codec,
        src.clone(),
        engine_hdr::Options {
            try_private_hdr: false,
            try_honor_ehdr: false,
            already_ultra_hdr: false,
            allow_legacy_conversion: true,
        },
    )
    .unwrap();
    assert_eq!(off.image, src);
    assert_eq!(off.report["status"], "unsupported-preserved");
    assert!(off.honor_extension.is_some());

    // `try_private_hdr = true` alone does NOT trigger calibrated Honor EHDR when `try_honor_ehdr = false`.
    let legacy_only = engine_hdr::process(
        &codec,
        src.clone(),
        engine_hdr::Options {
            try_private_hdr: true,
            try_honor_ehdr: false,
            already_ultra_hdr: false,
            allow_legacy_conversion: true,
        },
    )
    .unwrap();
    assert_eq!(legacy_only.image, src);
    assert_eq!(legacy_only.report["status"], "unsupported-preserved");
    assert!(legacy_only.honor_extension.is_some());

    // Enabled (try_honor_ehdr = true) with NoNative: safely refuses and preserves original.
    let no_codec = engine_hdr::process(
        &NoNative,
        src.clone(),
        engine_hdr::Options {
            try_private_hdr: false,
            try_honor_ehdr: true,
            already_ultra_hdr: false,
            allow_legacy_conversion: true,
        },
    )
    .unwrap();
    assert_eq!(no_codec.image, src);
    assert_eq!(no_codec.report["status"], "unsupported-preserved");
    assert!(no_codec.honor_extension.is_some());

    // Enabled (try_honor_ehdr = true, try_private_hdr = false) with Native codec: converts via honor_ehdr!
    let on = engine_hdr::process(
        &codec,
        src.clone(),
        engine_hdr::Options {
            try_private_hdr: false,
            try_honor_ehdr: true,
            already_ultra_hdr: false,
            allow_legacy_conversion: true,
        },
    )
    .unwrap();
    assert_eq!(on.report["status"], "converted-experimental");
    assert_eq!(on.report["output"], "ultra-hdr+iso");
    assert_eq!(on.report["profile"], honor_ehdr::PROFILE);
    assert!(on.honor_extension.is_none());
    assert_eq!(
        jpeg::coding_hash(&on.image).unwrap(),
        jpeg::coding_hash(&src).unwrap()
    );
    assert!(validate_ultrahdr(&on.image, false, Some(6), 1).is_ok());

    // Uncalibrated Honor EHDR (no luma, unknown magic, no APP7/APP9) stays preserved even when try_honor_ehdr = true.
    let uncalibrated = {
        let mut img = synthetic_jpeg(32, 24, 3, &[], false);
        img.extend_from_slice(&build_honor_tail_variant(
            &[],
            0x0101,
            0x0000_0000,
            Some(b"\0"),
        ));
        img
    };
    let uncal = engine_hdr::process(
        &codec,
        uncalibrated.clone(),
        engine_hdr::Options {
            try_private_hdr: false,
            try_honor_ehdr: true,
            already_ultra_hdr: false,
            allow_legacy_conversion: true,
        },
    )
    .unwrap();
    assert_eq!(uncal.image, uncalibrated);
    assert_eq!(uncal.report["status"], "unsupported-preserved");
    assert!(uncal.honor_extension.is_some());

    // End-to-end static_hdr::convert: skipped by default, converts & resumes when honor_ehdr = true!
    let dir = Dir::new("honor-ehdr-static");
    let input_path = dir.0.join("honor_ehdr.jpg");
    let target = dir.0.join("out");
    std::fs::write(&input_path, &src).unwrap();

    let default_opts = ConversionOptions::default();
    assert!(!default_opts.legacy_hdr && !default_opts.honor_ehdr);
    let skipped = static_hdr::convert(
        &codec,
        &input_path,
        &target,
        &default_opts,
        &StopToken::new(),
        false,
        &Default::default(),
    )
    .unwrap();
    assert_eq!(skipped["status"], "skipped");
    assert!(!target.exists());

    let on_opts = ConversionOptions {
        honor_ehdr: true,
        ..Default::default()
    };
    assert!(!on_opts.legacy_hdr && on_opts.honor_ehdr);
    for expected in ["converted", "resumed"] {
        let r = static_hdr::convert(
            &codec,
            &input_path,
            &target,
            &on_opts,
            &StopToken::new(),
            false,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(r["status"], expected);
        assert_eq!(r["hdr"]["status"], "converted-experimental");
        assert_eq!(r["hdr"]["profile"], honor_ehdr::PROFILE);
        output::verify(&target).unwrap();
    }
    let out_jpg = std::fs::read(target.join("honor_ehdr.jpg")).unwrap();
    assert!(validate_ultrahdr(&out_jpg, false, Some(6), 1).is_ok());
}

#[test]
fn honor_to_google_live_photo_with_ehdr_obeys_independent_switch() {
    let mp4 = engine_support::video();

    let mut live_ehdr = build_synthetic_honor_ehdr(32, 24, Some(1), Some(1.194052), true, true);
    live_ehdr.extend_from_slice(&mp4);
    let footer = format!(
        "{:<20}{:<20}{:<20}",
        "v2_f2",
        "33:1000",
        format!("LIVE_{}", mp4.len() + 20)
    );
    live_ehdr.extend_from_slice(footer.as_bytes());

    let dir = Dir::new("honor-ehdr-live");
    let input_path = dir.0.join("live_ehdr.jpg");
    std::fs::write(&input_path, &live_ehdr).unwrap();

    let codec = SyntheticCodec {
        emit_sof_before_dqt: true,
    };

    // Default (honor_ehdr = false): live photo converts normally, private EHDR extension preserved.
    let out_off = dir.0.join("out-off");
    let off_opts = ConversionOptions {
        direction: "honor-to-google".into(),
        ..Default::default()
    };
    assert!(!off_opts.honor_ehdr);
    let r_off = honor_to_google::convert(
        &codec,
        &input_path,
        &out_off,
        &off_opts,
        &StopToken::new(),
        false,
        &Default::default(),
    )
    .unwrap();
    assert_eq!(r_off["status"], "converted");
    assert_eq!(r_off["hdr"]["status"], "unsupported-preserved");
    let m_off = output::verify(&out_off).unwrap();
    let res_off =
        std::fs::read(out_off.join(m_off["output_files"]["motionphoto"].as_str().unwrap()))
            .unwrap();
    let parsed_off = format::parse(&res_off).unwrap();
    assert_eq!(parsed_off.format, "google-compatible");
    assert!(!parsed_off.ultra);
    assert!(engine_hdr::honor_private(&parsed_off.still)
        .unwrap()
        .is_some());

    // Enabled (honor_ehdr = true, legacy_hdr = false): converts to Google MotionPhoto + Ultra HDR!
    let out_on = dir.0.join("out-on");
    let on_opts = ConversionOptions {
        direction: "honor-to-google".into(),
        honor_ehdr: true,
        ..Default::default()
    };
    let r = honor_to_google::convert(
        &codec,
        &input_path,
        &out_on,
        &on_opts,
        &StopToken::new(),
        false,
        &Default::default(),
    )
    .unwrap();
    assert_eq!(r["status"], "converted");
    assert_eq!(r["hdr"]["status"], "converted-experimental");
    assert_eq!(r["hdr"]["profile"], honor_ehdr::PROFILE);

    let m = output::verify(&out_on).unwrap();
    let result =
        std::fs::read(out_on.join(m["output_files"]["motionphoto"].as_str().unwrap())).unwrap();
    let parsed = format::parse(&result).unwrap();
    assert_eq!(parsed.format, "google-compatible");
    assert!(parsed.ultra);
    assert!(parsed.timestamp.is_some());
    assert_eq!(parsed.video(&result), mp4.as_slice());
    let src_parsed = format::parse(&live_ehdr).unwrap();
    assert_eq!(
        format::coding_hash(&parsed.still).unwrap(),
        format::coding_hash(&src_parsed.still).unwrap(),
        "primary coding hash must stay 100% lossless"
    );
    assert!(engine_hdr::honor_private(&parsed.still).unwrap().is_none());
    let vr = validate_ultrahdr(&result, true, Some(1), 1)
        .expect("honor-to-google 3-part MotionPhoto + Ultra HDR must pass validate_ultrahdr");
    assert_eq!(vr.mp_entry_tiff_offset, MPF_ENTRY_TIFF_OFFSET);
    assert_eq!(vr.motion_photo_bytes, Some(mp4.len()));
    assert!(vr.mpf_before_dqt && vr.has_iso21496_primary && vr.has_icc_profile);
}

#[test]
fn honor_to_google_batch_static_and_live_ehdr_end_to_end() {
    let mp4 = engine_support::video();

    let mut live_ehdr = build_synthetic_honor_ehdr(32, 24, Some(1), Some(1.194052), true, true);
    live_ehdr.extend_from_slice(&mp4);
    let footer = format!(
        "{:<20}{:<20}{:<20}",
        "v2_f2",
        "33:1000",
        format!("LIVE_{}", mp4.len() + 20)
    );
    live_ehdr.extend_from_slice(footer.as_bytes());

    // Track 1 (obfuscated embedded luma) + Track 2 (portrait JSON ExtInfo) static Honor EHDR stills.
    let static_t2 = build_synthetic_honor_ehdr(32, 24, Some(1), Some(1.35), true, true);
    let t1_segs = vec![
        pyjpeg::app(0xE1, &build_exif_with_ifd1_thumbnail(1, false)).unwrap(),
        build_app7(1.25),
        build_app9(5461, 100),
    ];
    let mut static_t1 = synthetic_jpeg(32, 24, 3, &t1_segs, false);
    let obf_luma = build_obfuscated_luma_jpeg(32, 24);
    static_t1.extend_from_slice(&build_honor_tail_variant(
        &obf_luma,
        0x0100_0101,
        EHDR_CALIBRATION_MAGIC,
        Some(b"\0"),
    ));

    let dir = Dir::new("honor-to-google-batch-ehdr");
    let src_dir = dir.0.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    let live_path = src_dir.join("live.jpg");
    let static_t1_path = src_dir.join("static_t1.jpg");
    let static_t2_path = src_dir.join("static_t2.jpg");
    std::fs::write(&live_path, &live_ehdr).unwrap();
    std::fs::write(&static_t1_path, &static_t1).unwrap();
    std::fs::write(&static_t2_path, &static_t2).unwrap();

    let codec = SyntheticCodec {
        emit_sof_before_dqt: true,
    };

    // Scan under honor-to-google must admit both live and static Honor EHDR photos.
    let rows = batch::scan(
        &codec,
        std::slice::from_ref(&src_dir),
        "honor-to-google",
        &StopToken::new(),
        Some(1),
        |_| {},
        |_, _| {},
    )
    .unwrap();
    assert_eq!(rows.len(), 3);
    let live_row = rows.iter().find(|r| r.relative == "live.jpg").unwrap();
    assert!(live_row.is_motion && live_row.hdr == "荣耀私有 HDR");
    for name in ["static_t1.jpg", "static_t2.jpg"] {
        let row = rows.iter().find(|r| r.relative == name).unwrap();
        assert!(
            !row.is_motion
                && row.confirmed_static
                && row.is_static_hdr()
                && row.hdr == "荣耀私有 HDR",
            "{name} should scan as static Honor EHDR, got: {row:?}"
        );
    }

    // Batch with honor_ehdr = false: live converts preserving private EHDR; static EHDR skipped without failing.
    let out_off = dir.0.join("out-off");
    let off_opts = ConversionOptions {
        direction: "honor-to-google".into(),
        ..Default::default()
    };
    let outcome_off = batch::run(
        &codec,
        &batch::RunRequest {
            sources: std::slice::from_ref(&src_dir),
            output: &out_off,
            options: &off_opts,
            scan_rows: Some(&rows),
            concurrency: Some(1),
        },
        &StopToken::new(),
        None,
        |_| {},
    )
    .unwrap();
    assert_eq!(outcome_off.counts.get("converted").copied().unwrap_or(0), 1);
    assert_eq!(outcome_off.counts.get("skipped").copied().unwrap_or(0), 2);
    assert_eq!(outcome_off.counts.get("failed").copied().unwrap_or(0), 0);

    // Batch with honor_ehdr = true: live -> 3-part Google MotionPhoto + Ultra HDR; both statics -> Ultra HDR v1.1 + ISO 21496-1.
    let out_on = dir.0.join("out-on");
    let on_opts = ConversionOptions {
        direction: "honor-to-google".into(),
        honor_ehdr: true,
        ..Default::default()
    };
    let outcome_on = batch::run(
        &codec,
        &batch::RunRequest {
            sources: std::slice::from_ref(&src_dir),
            output: &out_on,
            options: &on_opts,
            scan_rows: Some(&rows),
            concurrency: Some(1),
        },
        &StopToken::new(),
        None,
        |_| {},
    )
    .unwrap();
    assert_eq!(outcome_on.counts.get("converted").copied().unwrap_or(0), 3);
    assert_eq!(outcome_on.counts.get("failed").copied().unwrap_or(0), 0);

    let live_pkg = out_on.join("live.jpg.motionphoto");
    let live_m = output::verify(&live_pkg).unwrap();
    let live_out =
        std::fs::read(live_pkg.join(live_m["output_files"]["motionphoto"].as_str().unwrap()))
            .unwrap();
    let live_parsed = format::parse(&live_out).unwrap();
    assert_eq!(live_parsed.format, "google-compatible");
    assert!(live_parsed.ultra);
    assert_eq!(live_parsed.video(&live_out), mp4.as_slice());
    assert!(validate_ultrahdr(&live_out, true, Some(1), 1).is_ok());

    for (name, orig) in [("static_t1.jpg", &static_t1), ("static_t2.jpg", &static_t2)] {
        let pkg = out_on.join(format!("{name}.static-hdr"));
        let m = output::verify(&pkg).unwrap();
        assert_eq!(m["hdr"]["profile"], honor_ehdr::PROFILE);
        let out_bytes =
            std::fs::read(pkg.join(m["output_files"]["static"].as_str().unwrap())).unwrap();
        assert_eq!(
            format::coding_hash(&out_bytes).unwrap(),
            format::coding_hash(orig).unwrap(),
            "{name} coding hash must be lossless"
        );
        assert!(validate_ultrahdr(&out_bytes, false, Some(1), 1).is_ok());
    }
}

#[test]
fn to_apple_live_photo_with_ehdr_obeys_independent_switch() {
    let mp4 = engine_support::video();

    let mut live_ehdr = build_synthetic_honor_ehdr(32, 24, Some(1), Some(1.194052), true, true);
    live_ehdr.extend_from_slice(&mp4);
    let footer = format!(
        "{:<20}{:<20}{:<20}",
        "v2_f2",
        "33:1000",
        format!("LIVE_{}", mp4.len() + 20)
    );
    live_ehdr.extend_from_slice(footer.as_bytes());

    let dir = Dir::new("honor-ehdr-to-apple");
    let input_path = dir.0.join("live_ehdr.jpg");
    std::fs::write(&input_path, &live_ehdr).unwrap();

    let codec = SyntheticCodec {
        emit_sof_before_dqt: true,
    };

    // Default (honor_ehdr = false): live photo converts normally, private EHDR preserved untouched.
    let out_off = dir.0.join("off.livephoto");
    let off_opts = ConversionOptions::default();
    assert!(!off_opts.honor_ehdr);
    let r_off = batch::convert(
        &codec,
        &input_path,
        &out_off,
        &off_opts,
        &StopToken::new(),
        false,
        &Default::default(),
    )
    .unwrap();
    assert_eq!(r_off["status"], "converted");
    assert_eq!(r_off["hdr"]["status"], "unsupported-preserved");
    let m_off = output::verify(&out_off).unwrap();
    let still_off =
        std::fs::read(out_off.join(m_off["output_files"]["still"].as_str().unwrap())).unwrap();
    assert_eq!(jpeg::image_ranges(&still_off).unwrap().len(), 1);
    assert!(engine_hdr::honor_private(&still_off).unwrap().is_some());

    // Enabled (honor_ehdr = true, legacy_hdr = false): live photo still converts to valid Ultra HDR
    // with Apple MakerNote ContentIdentifier intact!
    let out_on = dir.0.join("on.livephoto");
    let on_opts = ConversionOptions {
        honor_ehdr: true,
        ..Default::default()
    };
    let r = batch::convert(
        &codec,
        &input_path,
        &out_on,
        &on_opts,
        &StopToken::new(),
        false,
        &Default::default(),
    )
    .unwrap();
    assert_eq!(r["status"], "converted");
    assert_eq!(r["hdr"]["status"], "converted-experimental");
    assert_eq!(r["hdr"]["profile"], honor_ehdr::PROFILE);

    let m = output::verify(&out_on).unwrap();
    let still_bytes =
        std::fs::read(out_on.join(m["output_files"]["still"].as_str().unwrap())).unwrap();
    assert!(validate_ultrahdr(&still_bytes, false, Some(1), 1).is_ok());
    assert!(
        momentstays_core::live::still_content_identifier(&still_bytes)
            .unwrap()
            .is_some()
    );
}

// =========================================================================
// P0 #1 / #2 / #3: JSON ExtInfo, Direct EhdrEn, Obfuscated Luma & C/D/E/F routing
// =========================================================================

fn build_obfuscated_luma_jpeg(w: u16, h: u16) -> Vec<u8> {
    let mut out = vec![0xFF, 0x67]; // obfuscated SOI (0xD8 -> 0x67)
                                    // obfuscated APP0 (0xE0 -> 0x79)
    let jfif = b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0";
    out.extend_from_slice(&[0xFF, 0x79]);
    out.extend_from_slice(&((jfif.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(jfif);
    // obfuscated DQT (0xDB -> 0x82)
    let dqt = [0u8; 65];
    out.extend_from_slice(&[0xFF, 0x82]);
    out.extend_from_slice(&((dqt.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&dqt);
    // obfuscated SOF0 (0xC0 -> 0x65), 8-bit 1-channel grayscale
    let mut sof = vec![8];
    sof.extend_from_slice(&h.to_be_bytes());
    sof.extend_from_slice(&w.to_be_bytes());
    sof.extend_from_slice(&[1, 1, 0x11, 0]);
    out.extend_from_slice(&[0xFF, 0x65]);
    out.extend_from_slice(&((sof.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&sof);
    // standard DHT (0xC4)
    let dht = [0u8, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    out.extend_from_slice(&pyjpeg::app(0xC4, &dht).unwrap());
    // standard SOS (0xDA) + entropy bytes + obfuscated EOI (0xD9 -> 0x76)
    let sos = [1u8, 1, 0, 0, 0x3F, 0];
    out.extend_from_slice(&pyjpeg::app(0xDA, &sos).unwrap());
    out.extend_from_slice(&[0x8A, 0x28, 0xFF, 0x00, 0x2B, 0xFF, 0x76]);
    out
}

fn build_honor_tail_variant(
    luma: &[u8],
    mode_flags: u32,
    magic: u32,
    extinfo_json: Option<&[u8]>,
) -> Vec<u8> {
    let mut t = vec![0u8; 32];
    t[0..4].copy_from_slice(&16u32.to_le_bytes());
    t.extend_from_slice(&32u32.to_le_bytes());
    t.extend_from_slice(b"CDRDATA\0");
    t.extend_from_slice(luma);
    let mut ehdren = build_ehdren_block(true, 464, 215, 2500);
    ehdren[4..8].copy_from_slice(&mode_flags.to_le_bytes());
    ehdren[24..28].copy_from_slice(&magic.to_le_bytes());
    t.extend_from_slice(&ehdren);
    t.extend_from_slice(&128u32.to_le_bytes());
    t.extend_from_slice(&((luma.len() + 132) as u32).to_le_bytes());
    t.extend_from_slice(honor_ehdr::EHDREN_TAG);
    if let Some(json_bytes) = extinfo_json {
        t.extend_from_slice(json_bytes);
        t.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        t.extend_from_slice(EXTINFO_MAGIC);
    }
    t
}

#[test]
fn p0_1_portrait_json_extinfo_and_direct_ehdren_trailers_are_supported() {
    let codec = SyntheticCodec {
        emit_sof_before_dqt: true,
    };
    let base_segs = |ori: u16| {
        vec![
            pyjpeg::app(0xE1, &build_exif_with_ifd1_thumbnail(ori, false)).unwrap(),
            build_app7(2.500078),
            build_app9(5045, 130),
        ]
    };

    // Group E: Portrait JSON ExtInfo (44 bytes NUL-terminated JSON) + HiHonor_ExtInfo
    let por_json = b"{\"DType\":\"ELP-AN00\",\"YG\":\"1\",\"scene\":\"POR\"}\0";
    assert_eq!(por_json.len(), 44);
    let mut portrait = synthetic_jpeg(32, 40, 3, &base_segs(1), false);
    portrait.extend_from_slice(&build_honor_tail_variant(
        &[],
        0x0101,
        0x1E32_0D05,
        Some(por_json),
    ));

    let end_p = jpeg::image_end(&portrait).unwrap();
    let framed_p = momentstays_core::hdr::honor_ehdr(&portrait, end_p)
        .unwrap()
        .expect("hdr::honor_ehdr must accept JSON ExtInfo");
    assert_eq!(framed_p.header.len(), 128);
    assert!(framed_p.luma.is_empty());

    let meta_p = parse_honor_ehdr(&portrait, true).unwrap().unwrap();
    assert_eq!(
        meta_p.ehdr.extinfo_json.as_deref(),
        Some("{\"DType\":\"ELP-AN00\",\"YG\":\"1\",\"scene\":\"POR\"}")
    );
    let conv_p = honor_ehdr::convert(&codec, &portrait).unwrap();
    assert!(validate_ultrahdr(&conv_p.bytes, false, Some(1), 1).is_ok());

    let route_p = engine_hdr::process(
        &codec,
        portrait.clone(),
        engine_hdr::Options {
            try_private_hdr: false,
            try_honor_ehdr: true,
            already_ultra_hdr: false,
            allow_legacy_conversion: true,
        },
    )
    .unwrap();
    assert_eq!(route_p.report["status"], "converted-experimental");
    assert_eq!(route_p.report["profile"], honor_ehdr::PROFILE);
    assert!(validate_ultrahdr(&route_p.image, false, Some(1), 1).is_ok());

    // Group F: Direct HiHonor_EhdrEn trailer without HiHonor_ExtInfo (both plain & obfuscated luma)
    for (luma, flags) in [
        (synthetic_jpeg(32, 40, 1, &[], false), 0x0101u32),
        (build_obfuscated_luma_jpeg(40, 32), 0x0100_0101u32),
    ] {
        let (w, h) = if flags & 0x0100_0000 != 0 {
            (40, 32)
        } else {
            (32, 40)
        };
        let mut direct = synthetic_jpeg(w, h, 3, &base_segs(1), false);
        direct.extend_from_slice(&build_honor_tail_variant(&luma, flags, 0x1E32_0D05, None));

        let end_d = jpeg::image_end(&direct).unwrap();
        let framed_d = momentstays_core::hdr::honor_ehdr(&direct, end_d)
            .unwrap()
            .expect("hdr::honor_ehdr must accept direct HiHonor_EhdrEn");
        assert_eq!(framed_d.header.len(), 128);
        assert_eq!(framed_d.luma, luma.as_slice());

        let conv_d = honor_ehdr::convert(&codec, &direct).unwrap();
        assert!(validate_ultrahdr(&conv_d.bytes, false, Some(1), 1).is_ok());

        let route_d = engine_hdr::process(
            &codec,
            direct,
            engine_hdr::Options {
                try_private_hdr: false,
                try_honor_ehdr: true,
                already_ultra_hdr: false,
                allow_legacy_conversion: true,
            },
        )
        .unwrap();
        assert_eq!(route_d.report["status"], "converted-experimental");
        assert_eq!(route_d.report["profile"], honor_ehdr::PROFILE);
    }

    // Invalid ExtInfo JSON payload (e.g., non-JSON NUL bytes with len=2) must still be refused!
    let mut bad_json = synthetic_jpeg(32, 40, 3, &base_segs(1), false);
    bad_json.extend_from_slice(&build_honor_tail_variant(
        &[],
        0x0101,
        0x1E32_0D05,
        Some(b"\0\0"),
    ));
    let end_bad = jpeg::image_end(&bad_json).unwrap();
    assert!(momentstays_core::hdr::honor_ehdr(&bad_json, end_bad).is_err());
}

#[test]
fn p0_2_and_p0_3_obfuscated_luma_and_plain_luma_112_route_to_honor_ehdr() {
    let codec = SyntheticCodec {
        emit_sof_before_dqt: true,
    };
    let segs = vec![
        pyjpeg::app(0xE1, &build_exif_with_ifd1_thumbnail(1, false)).unwrap(),
        build_app7(3.726),
        build_app9(5461, 100),
    ];

    // Group D: Landscape obfuscated-marker luma JPEG (mode_flags = 0x01000101)
    let obf_luma = build_obfuscated_luma_jpeg(40, 32);
    let mut landscape = synthetic_jpeg(40, 32, 3, &segs, false);
    landscape.extend_from_slice(&build_honor_tail_variant(
        &obf_luma,
        0x0100_0101,
        0x1E32_0D05,
        Some(b"\0"),
    ));
    let end_l = jpeg::image_end(&landscape).unwrap();
    let parsed_l = momentstays_core::hdr::honor_ehdr(&landscape, end_l)
        .unwrap()
        .expect("hdr::honor_ehdr must validate obfuscated luma JPEG");
    assert_eq!(parsed_l.luma, obf_luma.as_slice());

    let route_d = engine_hdr::process(
        &codec,
        landscape.clone(),
        engine_hdr::Options {
            try_private_hdr: false,
            try_honor_ehdr: true,
            already_ultra_hdr: false,
            allow_legacy_conversion: true,
        },
    )
    .unwrap();
    assert_eq!(route_d.report["status"], "converted-experimental");
    assert_eq!(route_d.report["profile"], honor_ehdr::PROFILE);
    assert_eq!(
        jpeg::coding_hash(&route_d.image).unwrap(),
        jpeg::coding_hash(&landscape).unwrap()
    );
    assert!(validate_ultrahdr(&route_d.image, false, Some(1), 1).is_ok());

    // Corrupted obfuscated luma (truncated or missing bit24) must still be rejected!
    let mut bad_obf = obf_luma.clone();
    bad_obf.pop();
    let mut bad_trunc = synthetic_jpeg(40, 32, 3, &segs, false);
    bad_trunc.extend_from_slice(&build_honor_tail_variant(
        &bad_obf,
        0x0100_0101,
        0x1E32_0D05,
        Some(b"\0"),
    ));
    let end_bt = jpeg::image_end(&bad_trunc).unwrap();
    assert!(momentstays_core::hdr::honor_ehdr(&bad_trunc, end_bt).is_err());

    let mut bad_flag = synthetic_jpeg(40, 32, 3, &segs, false);
    bad_flag.extend_from_slice(&build_honor_tail_variant(
        &obf_luma,
        0x0000_0101, // bit 24 NOT set -> must not accept obfuscated markers!
        0x1E32_0D05,
        Some(b"\0"),
    ));
    let end_bf = jpeg::image_end(&bad_flag).unwrap();
    assert!(momentstays_core::hdr::honor_ehdr(&bad_flag, end_bf).is_err());

    // Group C: Static portrait 11.0.0.112 with plain embedded luma JPEG -> routes to honor_ehdr
    let plain_luma = synthetic_jpeg(32, 40, 1, &[], false);
    let mut group_c = synthetic_jpeg(32, 40, 3, &segs, false);
    group_c.extend_from_slice(&build_honor_tail_variant(
        &plain_luma,
        0x0101,
        0x1E32_2CD6,
        Some(b"\0"),
    ));
    let route_c = engine_hdr::process(
        &codec,
        group_c.clone(),
        engine_hdr::Options {
            try_private_hdr: false,
            try_honor_ehdr: true,
            already_ultra_hdr: false,
            allow_legacy_conversion: true,
        },
    )
    .unwrap();
    assert_eq!(route_c.report["status"], "converted-experimental");
    assert_eq!(route_c.report["profile"], honor_ehdr::PROFILE);
    assert!(validate_ultrahdr(&route_c.image, false, Some(1), 1).is_ok());
}

// =========================================================================
// Dual-track ground-truth calibration & ISO 21496-1 rational offset tests
// =========================================================================

#[test]
fn dual_track_ground_truth_calibration_and_iso_offset_checks() {
    let codec = SyntheticCodec {
        emit_sof_before_dqt: true,
    };

    // 1. Track 1: L <= 141 bit-identical to profile::log_gain; L > 141 C¹ smooth shoulder.
    for l in 0..=141u8 {
        let l_norm = f64::from(l) / 255.0;
        let y_norm = 0.42;
        assert_eq!(
            track1_log_gain(l_norm, y_norm),
            profile::log_gain(l_norm, y_norm).clamp(0.0, profile::STOPS)
        );
    }
    // Check C¹ continuity across L=141 and shoulder lift at L=255
    let l0 = 141.0 / 255.0;
    let eps = 1e-5;
    let d_left = (track1_log_gain(l0, 0.5) - track1_log_gain(l0 - eps, 0.5)) / eps;
    let d_right = (track1_log_gain(l0 + eps, 0.5) - track1_log_gain(l0, 0.5)) / eps;
    assert!(
        (d_left - d_right).abs() < 1e-3,
        "shoulder at L=141 must be C¹ smooth (left={d_left}, right={d_right})"
    );
    let ev_255 = track1_log_gain(1.0, 1.0);
    let base_255 = profile::log_gain(1.0, 1.0);
    assert!(
        ev_255 > base_255 + 0.06 && ev_255 <= TRACK1_STOPS,
        "L=255 should receive smooth shoulder lift within STOPS: ev_255={ev_255}, base={base_255}"
    );

    // 2. Track 1 unmasking & end-to-end conversion on D-group obfuscated luma JPEG
    let obf = build_obfuscated_luma_jpeg(32, 24);
    let unmasked = unmask_obfuscated_luma_jpeg(&obf).unwrap();
    assert_eq!(&unmasked[0..2], &[0xFF, 0xD8]);
    assert_eq!(&unmasked[unmasked.len() - 2..], &[0xFF, 0xD9]);
    let parsed_unmasked = parse_jpeg_structure(&unmasked).unwrap();
    assert_eq!(parsed_unmasked.eoi_end, unmasked.len());
    // Entropy bytes (including FF 00 byte-stuffing) must be untouched!
    assert!(unmasked
        .windows(5)
        .any(|w| w == [0x8A, 0x28, 0xFF, 0x00, 0x2B]));

    let segs = vec![
        pyjpeg::app(0xE1, &build_exif_with_ifd1_thumbnail(1, false)).unwrap(),
        build_app7(2.427),
        build_app9(5044, 130),
    ];
    let mut d_group = synthetic_jpeg(32, 24, 3, &segs, false);
    d_group.extend_from_slice(&build_honor_tail_variant(
        &obf,
        0x0100_0101,
        0x1E32_0D05,
        Some(b"\0"),
    ));
    let out_d = honor_ehdr::convert(&codec, &d_group).unwrap();
    assert_eq!(out_d.params.track, GainMapTrack::EmbeddedLuma);
    assert!((out_d.params.gain_map_max_log2 - TRACK1_STOPS).abs() < 1e-9);
    assert!((out_d.validation.iso21496.offset_sdr - CALIBRATED_OFFSET).abs() < 1e-9);
    assert!((out_d.validation.iso21496.offset_hdr - CALIBRATED_OFFSET).abs() < 1e-9);
    assert!(out_d.metadata.embedded_luma.as_ref().unwrap().obfuscated);

    // Track 1 direct compute_gain_map_from_luma sanity (1:1 and 4x4)
    let rgba = codec
        .decode_srgb_jpeg(&d_group[..out_d.metadata.primary_jpeg_bytes])
        .unwrap()
        .unwrap();
    let luma = codec.decode_gray_jpeg(&unmasked).unwrap().unwrap();
    let (gm_1x, _) = compute_gain_map_from_luma(&luma, &rgba, &out_d.params, 1).unwrap();
    let (gm_4x, _) = compute_gain_map_from_luma(&luma, &rgba, &out_d.params, 4).unwrap();
    assert_eq!((gm_1x.width, gm_1x.height), (32, 24));
    assert_eq!((gm_4x.width, gm_4x.height), (8, 6));
    assert!(*gm_1x.pixels.last().unwrap() > gm_1x.pixels[0]);

    // 3. Track 2: Live (scene-invariant across Lux=191/434/741 and word[10]=0x00040100/0x00040102)
    for (lux, scene_word) in [
        (191u32, 0x0004_0100u32),
        (434, 0x0004_0100),
        (741, 0x0004_0102),
    ] {
        let mut live = synthetic_jpeg(32, 24, 3, &segs, false);
        let mut ehdren = build_ehdren_block(true, lux, 250, 4000);
        ehdren[40..44].copy_from_slice(&scene_word.to_le_bytes());
        live.extend_from_slice(&build_extinfo_single(&ehdren));
        let meta = parse_honor_ehdr(&live, true).unwrap().unwrap();
        assert!(!meta.ehdr.is_portrait());
        let params = compute_ultrahdr_params(&meta);
        assert_eq!(params.track, GainMapTrack::ToneCurveLive);
        assert!((params.base_gain_linear - 1.267).abs() < 1e-9);
        assert!((params.gain_slope_linear - 0.233).abs() < 1e-9);
        assert!((params.max_content_boost_linear - 1.50).abs() < 1e-9);
        assert!((params.gain_map_max_log2 - 1.50_f64.log2()).abs() < 1e-9);
    }

    // Portrait discrete selection by EhdrEn word[10] low byte (0x02 restrained 1.30x even at
    // high Lux=461; 0x00 dark-scene 1.50x), plus JSON-only word[10]==0 ADRC fallback.
    let por_json = b"{\"DType\":\"ELP-AN00\",\"YG\":\"1\",\"scene\":\"POR\"}\0";
    for (lux, adrc, scene_word, exp_base, exp_slope, exp_max) in [
        // Daylight portrait (#3): word[10]=0x00030102 -> restrained 1.30x
        (
            201u32,
            1.142_f32,
            0x0003_0102u32,
            1.138_f64,
            0.158_f64,
            1.300_f64,
        ),
        // High-Lux indoor portrait (#11): Lux=461, word[10]=0x00030102 -> MUST stay restrained 1.30x!
        (461, 2.500, 0x0003_0102, 1.138, 0.158, 1.300),
        // Mid-Lux indoor portrait (#12): Lux=281, word[10]=0x00030102 -> restrained 1.30x
        (281, 2.463, 0x0003_0102, 1.138, 0.158, 1.300),
        // Dark night portrait (#6): Lux=474, word[10]=0x00030100 -> dark-scene 1.50x
        (474, 4.515, 0x0003_0100, 1.170, 0.300, 1.500),
        // JSON-only fallback (word[10]==0): ADRC < 3.5 -> restrained 1.30x; ADRC >= 3.5 -> 1.50x
        (461, 2.463, 0x0000_0000, 1.138, 0.158, 1.300),
        (474, 4.515, 0x0000_0000, 1.170, 0.300, 1.500),
    ] {
        let por_segs = vec![
            pyjpeg::app(0xE1, &build_exif_with_ifd1_thumbnail(1, false)).unwrap(),
            build_app7(adrc),
            build_app9(5044, 130),
        ];
        let mut por = synthetic_jpeg(32, 40, 3, &por_segs, false);
        let mut tail = vec![0u8; 32];
        tail[0..4].copy_from_slice(&16u32.to_le_bytes());
        tail.extend_from_slice(&32u32.to_le_bytes());
        tail.extend_from_slice(b"CDRDATA\0");
        let mut ehdren = build_ehdren_block(true, lux, 234, (adrc * 1000.0) as u32);
        ehdren[40..44].copy_from_slice(&scene_word.to_le_bytes());
        tail.extend_from_slice(&ehdren);
        tail.extend_from_slice(&128u32.to_le_bytes());
        tail.extend_from_slice(&132u32.to_le_bytes());
        tail.extend_from_slice(honor_ehdr::EHDREN_TAG);
        tail.extend_from_slice(por_json);
        tail.extend_from_slice(&(por_json.len() as u32).to_le_bytes());
        tail.extend_from_slice(EXTINFO_MAGIC);
        por.extend_from_slice(&tail);

        let meta = parse_honor_ehdr(&por, true).unwrap().unwrap();
        assert!(meta.ehdr.is_portrait());
        let params = compute_ultrahdr_params(&meta);
        assert_eq!(params.track, GainMapTrack::ToneCurvePortrait);
        assert!((params.base_gain_linear - exp_base).abs() < 1e-6);
        assert!((params.gain_slope_linear - exp_slope).abs() < 1e-6);
        assert!((params.max_content_boost_linear - exp_max).abs() < 1e-6);
        assert!((params.gain_map_max_log2 - exp_max.log2()).abs() < 1e-6);
        assert!((track2_linear_gain(0.0, exp_base, exp_slope, exp_max) - exp_base).abs() < 1e-9);
        assert!(
            (track2_linear_gain(1.0, exp_base, exp_slope, exp_max)
                - (exp_base + exp_slope).min(exp_max))
            .abs()
                < 1e-9
        );
    }

    // Portrait via EhdrEn word[10] >> 16 == 3 (even without JSON scene:"POR")
    let mut por_word = synthetic_jpeg(32, 40, 3, &segs, false);
    let mut ehdren_w = build_ehdren_block(true, 461, 214, 2500);
    ehdren_w[40..44].copy_from_slice(&0x0003_0102u32.to_le_bytes());
    por_word.extend_from_slice(&build_extinfo_single(&ehdren_w));
    let meta_w = parse_honor_ehdr(&por_word, true).unwrap().unwrap();
    assert!(meta_w.ehdr.is_portrait());
    let params_w = compute_ultrahdr_params(&meta_w);
    assert_eq!(params_w.track, GainMapTrack::ToneCurvePortrait);
    assert!((params_w.max_content_boost_linear - 1.300).abs() < 1e-6);

    // 4. ISO 21496-1 exact rational encoding: 0.0001 -> 1 / 10000 (not hardcoded 1/64!)
    let iso_payload = generate_iso21496_secondary_payload(&out_d.params);
    let ib = &iso_payload[honor_ehdr::container::ISO_NS.len()..];
    assert_eq!(ib.len(), 61);
    assert_eq!(i32::from_be_bytes(ib[45..49].try_into().unwrap()), 1);
    assert_eq!(u32::from_be_bytes(ib[49..53].try_into().unwrap()), 10_000);
    assert_eq!(i32::from_be_bytes(ib[53..57].try_into().unwrap()), 1);
    assert_eq!(u32::from_be_bytes(ib[57..61].try_into().unwrap()), 10_000);

    // 1/64 still encodes cleanly as (1, 64) when explicitly configured
    let mut params_64 = out_d.params;
    params_64.offset_sdr = 1.0 / 64.0;
    params_64.offset_hdr = 1.0 / 64.0;
    let iso_64 = generate_iso21496_secondary_payload(&params_64);
    let ib64 = &iso_64[honor_ehdr::container::ISO_NS.len()..];
    assert_eq!(i32::from_be_bytes(ib64[45..49].try_into().unwrap()), 1);
    assert_eq!(u32::from_be_bytes(ib64[49..53].try_into().unwrap()), 64);

    // Validator must reject ISO 21496-1 vs XMP OffsetSDR mismatch!
    let mut tampered = out_d.bytes.clone();
    let iso_pos = tampered
        .windows(honor_ehdr::container::ISO_NS.len() + 61)
        .rposition(|w| w.starts_with(honor_ehdr::container::ISO_NS))
        .expect("secondary ISO 21496-1 present");
    let bo_d_pos = iso_pos + honor_ehdr::container::ISO_NS.len() + 49;
    assert_eq!(
        u32::from_be_bytes(tampered[bo_d_pos..bo_d_pos + 4].try_into().unwrap()),
        10_000
    );
    tampered[bo_d_pos..bo_d_pos + 4].copy_from_slice(&64u32.to_be_bytes());
    assert!(validate_ultrahdr(&tampered, false, Some(1), 1).is_err());
}

// =========================================================================
// Read-only local real-sample parity test (ignored by default, no repo data)
// =========================================================================

#[test]
#[ignore = "requires local private Honor EHDR samples via HONOR_EHDR_FIXTURE_DIR"]
fn real_honor_ehdr_samples_match_prototype_and_validate() {
    let fixture_dir = std::path::PathBuf::from(
        std::env::var_os("HONOR_EHDR_FIXTURE_DIR").expect("HONOR_EHDR_FIXTURE_DIR"),
    );
    let output_dir = std::env::var_os("HONOR_EHDR_OUTPUT_DIR").map(std::path::PathBuf::from);
    if let Some(ref d) = output_dir {
        std::fs::create_dir_all(d).unwrap();
    }

    let expected_files = [
        "IMG_20261127_115059.jpg",
        "IMG_20261127_115115.jpg",
        "IMG_20261127_120046.jpg",
        "IMG_20261127_120056.jpg",
    ];

    let native = momentstays_core::platform::SystemNative;
    for name in expected_files {
        let path = fixture_dir.join(name);
        let raw = std::fs::read(&path).unwrap();
        let src_hash = momentstays_core::sha256_hex(&raw);

        let out = honor_ehdr::convert(&native, &raw).unwrap();
        assert_eq!(out.params.track, GainMapTrack::ToneCurveLive);
        assert!((out.params.max_content_boost_linear - 1.50).abs() < 1e-6);
        assert!((out.params.gain_map_max_log2 - 1.50_f64.log2()).abs() < 1e-6);
        assert!((out.validation.iso21496.offset_sdr - CALIBRATED_OFFSET).abs() < 1e-6);
        assert_eq!(out.validation.mp_entry_tiff_offset, 50);
        assert!(out.validation.has_exif && out.validation.exif_no_embedded_jpeg);
        assert!(out.validation.mpf_before_dqt);
        assert_eq!(out.validation.primary_dimensions, (3072, 4096));
        assert_eq!(out.validation.gainmap_dimensions, (3072, 4096));
        assert_eq!(
            jpeg::coding_hash(&out.bytes).unwrap(),
            jpeg::coding_hash(&raw[..out.metadata.primary_jpeg_bytes]).unwrap()
        );
        assert_eq!(native.image_decodes(&out.bytes), Some(true));
        // Confirm source file was strictly read-only
        assert_eq!(
            momentstays_core::sha256_hex(&std::fs::read(&path).unwrap()),
            src_hash
        );

        if let Some(ref d) = output_dir {
            std::fs::write(d.join(name), &out.bytes).unwrap();
        }
    }
}

#[test]
fn gainmap_lut_matches_exact_formula_within_one_lsb_both_tracks() {
    use momentstays_core::engine::{Gray, Rgba};
    use momentstays_core::honor_ehdr::gainmap::{
        compute_gain_map, compute_gain_map_from_luma, track1_log_gain, track2_linear_gain,
    };
    use momentstays_core::honor_ehdr::parse::UltraHdrParams;

    fn srgb_to_linear(c: f64) -> f64 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    fn ign(x: usize, y: usize) -> f64 {
        let v = 0.067_110_56_f64 * (x as f64) + 0.005_837_15_f64 * (y as f64);
        let f1 = v - v.floor();
        let f2 = 52.982_918_f64 * f1;
        (f2 - f2.floor()) - 0.5
    }

    // 256 x 64 grid exercising all 256 luma codes (including L <= 141 and L > 141 shoulder)
    // and diverse sRGB triplets across the entire [0, 1] luminance range.
    let (w, h) = (256usize, 64usize);
    let mut rgba_px = Vec::with_capacity(w * h * 4);
    let mut luma_px = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let r = x as u8;
            let g = ((x.wrapping_mul(3) + y.wrapping_mul(7)) & 0xFF) as u8;
            let b = ((255 - x).wrapping_add(y.wrapping_mul(5)) & 0xFF) as u8;
            rgba_px.extend_from_slice(&[r, g, b, 255]);
            luma_px.push(((x + y * 4) & 0xFF) as u8);
        }
    }
    let rgba = Rgba {
        width: w,
        height: h,
        stride: w * 4,
        pixels: rgba_px,
    };
    let luma = Gray {
        width: w,
        height: h,
        stride: w,
        pixels: luma_px,
    };

    // Track 1: precomputed luma LUT vs direct `track1_log_gain`.
    let t1_max_ev = 1.943416_f64;
    let t1_params = UltraHdrParams {
        track: GainMapTrack::EmbeddedLuma,
        base_gain_linear: 1.0,
        gain_slope_linear: 0.0,
        max_content_boost_linear: 2.0_f64.powf(t1_max_ev),
        min_content_boost_linear: 1.0,
        gain_map_min_log2: 0.0,
        gain_map_max_log2: t1_max_ev,
        gamma: 1.0,
        offset_sdr: 0.0001,
        offset_hdr: 0.0001,
        hdr_capacity_min_log2: 0.0,
        hdr_capacity_max_log2: t1_max_ev,
        r_drc_weight: 0.0,
    };
    let (t1_out, _) = compute_gain_map_from_luma(&luma, &rgba, &t1_params, 1).unwrap();
    let mut t1_max_diff = 0u8;
    let mut t1_nonzero_diff = 0usize;
    for y in 0..h {
        for x in 0..w {
            let off = (y * w + x) * 4;
            let y_srgb = 0.2126 * f64::from(rgba.pixels[off])
                + 0.7152 * f64::from(rgba.pixels[off + 1])
                + 0.0722 * f64::from(rgba.pixels[off + 2]);
            let ev = track1_log_gain(f64::from(luma.pixels[y * w + x]) / 255.0, y_srgb / 255.0);
            let exact = ((ev / t1_params.gain_map_max_log2) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
            let got = t1_out.pixels[y * w + x];
            let diff = got.abs_diff(exact);
            if diff > 0 {
                t1_nonzero_diff += 1;
            }
            t1_max_diff = t1_max_diff.max(diff);
        }
    }
    assert!(t1_max_diff <= 1, "Track 1 max diff {t1_max_diff} > 1 LSB");
    assert!(
        t1_nonzero_diff <= 4,
        "Track 1 unexpected rounding diffs: {t1_nonzero_diff}"
    );

    // Track 2: 4096-entry LUT vs exact per-pixel `f64::log2` formula.
    let t2_max_gain = 1.85_f64;
    let t2_max_ev = t2_max_gain.log2();
    let t2_params = UltraHdrParams {
        track: GainMapTrack::ToneCurvePortrait,
        base_gain_linear: 1.05,
        gain_slope_linear: 0.90,
        max_content_boost_linear: t2_max_gain,
        min_content_boost_linear: 1.0,
        gain_map_min_log2: 0.0,
        gain_map_max_log2: t2_max_ev,
        gamma: 1.0,
        offset_sdr: 0.0001,
        offset_hdr: 0.0001,
        hdr_capacity_min_log2: 0.0,
        hdr_capacity_max_log2: t2_max_ev,
        r_drc_weight: 0.0,
    };
    let dummy_lut = [0u32; 256];
    let (t2_out, _) = compute_gain_map(&rgba, &dummy_lut, &t2_params, 1).unwrap();
    let mut t2_max_diff = 0u8;
    let mut t2_nonzero_diff = 0usize;
    for y in 0..h {
        for x in 0..w {
            let off = (y * w + x) * 4;
            let y_lin = 0.2126 * srgb_to_linear(f64::from(rgba.pixels[off]) / 255.0)
                + 0.7152 * srgb_to_linear(f64::from(rgba.pixels[off + 1]) / 255.0)
                + 0.0722 * srgb_to_linear(f64::from(rgba.pixels[off + 2]) / 255.0);
            let g = track2_linear_gain(
                y_lin,
                t2_params.base_gain_linear,
                t2_params.gain_slope_linear,
                t2_params.max_content_boost_linear,
            );
            let u = (g.log2() / t2_params.gain_map_max_log2).clamp(0.0, 1.0);
            let exact = (u * 255.0 + 0.70 * ign(x, y)).round().clamp(0.0, 255.0) as u8;
            let got = t2_out.pixels[y * w + x];
            let diff = got.abs_diff(exact);
            if diff > 0 {
                t2_nonzero_diff += 1;
            }
            t2_max_diff = t2_max_diff.max(diff);
        }
    }
    assert!(t2_max_diff <= 1, "Track 2 max diff {t2_max_diff} > 1 LSB");
    assert!(
        t2_nonzero_diff < (w * h) / 500,
        "Track 2 LUT diff rate too high: {t2_nonzero_diff}/{}",
        w * h
    );
}
