use crate::engine_support;
use engine_support::{motion, video, Dir};
use momentstays_core::{
    engine::{batch, Native, NoNative, StopToken},
    model::{Cover, Vendor},
    mp4, remux,
};
use std::path::Path;

struct RefuseAudio;
impl Native for RefuseAudio {
    fn audio_decodes(&self, _: &Path, _: usize) -> momentstays_core::Result<Option<bool>> {
        Ok(Some(false))
    }
}

fn bx(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(tag);
    out.extend_from_slice(payload);
    out
}

fn full(tag: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut p = vec![
        version,
        ((flags >> 16) & 0xff) as u8,
        ((flags >> 8) & 0xff) as u8,
        (flags & 0xff) as u8,
    ];
    p.extend_from_slice(body);
    bx(tag, &p)
}

fn u32s(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

fn build_esds(asc: &[u8]) -> Vec<u8> {
    let mut dec_spec = vec![5, asc.len() as u8];
    dec_spec.extend_from_slice(asc);
    let mut dec_cfg = vec![
        4,
        (13 + dec_spec.len()) as u8,
        0x40,
        0x15,
        0,
        3,
        0,
        0,
        0xfa,
        0,
        0,
        0,
        0xfa,
        0,
        0,
    ];
    dec_cfg.extend_from_slice(&dec_spec);
    let sl = [6u8, 1, 2];
    let mut es = vec![3, (3 + dec_cfg.len() + sl.len()) as u8, 0, 0, 0];
    es.extend_from_slice(&dec_cfg);
    es.extend_from_slice(&sl);
    full(b"esds", 0, 0, &es)
}

struct AudioCase {
    name: &'static str,
    asc: &'static [u8],
    timescale: u32,
    mp4a_sample_rate: u32,
    sample_delta: u32,
    mp4a_version: u16,
    expected_spp: u32,
    packets: &'static [&'static [u8]],
}

// Minimal pure-silence AAC-LC, HE-AAC v1 (SBR), and HE-AAC v2 (PS) frames.
const LC_PKT: &[u8] = &[0x21, 0x00, 0x03, 0x40, 0x68, 0x1c];
const HE1_PKT0: &[u8] = &[
    0x21, 0x00, 0x03, 0x40, 0x68, 0x1b, 0xc1, 0x37, 0xec, 0x04, 0xf0, 0x21, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1a, 0x34, 0x00, 0x38,
];
const HE1_PKT1: &[u8] = &[
    0x21, 0x00, 0x03, 0x40, 0x68, 0x1b, 0xb4, 0x04, 0x2a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x38,
];
const HE2_PKT0: &[u8] = &[
    0x00, 0xd0, 0x00, 0x06, 0xdd, 0xfb, 0x01, 0x14, 0x10, 0x00, 0x00, 0x00, 0x00, 0x03, 0x92, 0xa0,
    0x80, 0x0e,
];
const HE2_PKT2: &[u8] = &[
    0x00, 0xd0, 0x00, 0x06, 0xcd, 0xfb, 0x01, 0x14, 0x10, 0x00, 0x00, 0x00, 0x00, 0x03, 0x51, 0x80,
    0x0e,
];
const HE2_PKT3: &[u8] = &[
    0x00, 0xd0, 0x00, 0x06, 0x9d, 0x02, 0x80, 0x00, 0x00, 0x00, 0x23, 0x00, 0x0e,
];

const LC_PKTS: &[&[u8]] = &[LC_PKT, LC_PKT, LC_PKT, LC_PKT, LC_PKT, LC_PKT];
const HE1_PKTS: &[&[u8]] = &[HE1_PKT0, HE1_PKT1, HE1_PKT1, HE1_PKT1, HE1_PKT1];
const HE2_PKTS: &[&[u8]] = &[HE2_PKT0, HE2_PKT0, HE2_PKT2, HE2_PKT3, HE2_PKT3];

const CASES: &[AudioCase] = &[
    AudioCase {
        name: "aac-lc-5byte-0x2b7-sbr0",
        asc: &[0x11, 0x90, 0x56, 0xe5, 0x00],
        timescale: 48_000,
        mp4a_sample_rate: 48_000,
        sample_delta: 1024,
        mp4a_version: 0,
        expected_spp: 1024,
        packets: LC_PKTS,
    },
    AudioCase {
        name: "aac-lc-5byte-iso-v1",
        asc: &[0x11, 0x90, 0x56, 0xe5, 0x00],
        timescale: 48_000,
        mp4a_sample_rate: 48_000,
        sample_delta: 1024,
        mp4a_version: 1,
        expected_spp: 1024,
        packets: LC_PKTS,
    },
    AudioCase {
        name: "he-aac-v1-core-ts",
        asc: &[0x13, 0x10, 0x56, 0xe5, 0x98],
        timescale: 24_000,
        mp4a_sample_rate: 24_000,
        sample_delta: 1024,
        mp4a_version: 0,
        expected_spp: 1024,
        packets: HE1_PKTS,
    },
    AudioCase {
        name: "he-aac-v1-output-ts",
        asc: &[0x13, 0x10, 0x56, 0xe5, 0x98],
        timescale: 48_000,
        mp4a_sample_rate: 48_000,
        sample_delta: 2048,
        mp4a_version: 0,
        expected_spp: 2048,
        packets: HE1_PKTS,
    },
    AudioCase {
        name: "he-aac-v2-core-ts",
        asc: &[0x13, 0x08, 0x56, 0xe5, 0x9d, 0x48, 0x80],
        timescale: 24_000,
        mp4a_sample_rate: 24_000,
        sample_delta: 1024,
        mp4a_version: 0,
        expected_spp: 1024,
        packets: HE2_PKTS,
    },
    AudioCase {
        name: "he-aac-v2-output-ts",
        asc: &[0x13, 0x08, 0x56, 0xe5, 0x9d, 0x48, 0x80],
        timescale: 48_000,
        mp4a_sample_rate: 48_000,
        sample_delta: 2048,
        mp4a_version: 0,
        expected_spp: 2048,
        packets: HE2_PKTS,
    },
    AudioCase {
        name: "he-aac-v1-explicit-aot5-core",
        asc: &[0x2b, 0x11, 0x88, 0x00],
        timescale: 24_000,
        mp4a_sample_rate: 24_000,
        sample_delta: 1024,
        mp4a_version: 0,
        expected_spp: 1024,
        packets: HE1_PKTS,
    },
    AudioCase {
        name: "he-aac-v1-explicit-aot5-output",
        asc: &[0x2b, 0x11, 0x88, 0x00],
        timescale: 48_000,
        mp4a_sample_rate: 48_000,
        sample_delta: 2048,
        mp4a_version: 0,
        expected_spp: 2048,
        packets: HE1_PKTS,
    },
    AudioCase {
        name: "he-aac-v2-explicit-aot29-core",
        asc: &[0xeb, 0x09, 0x88, 0x00],
        timescale: 24_000,
        mp4a_sample_rate: 24_000,
        sample_delta: 1024,
        mp4a_version: 0,
        expected_spp: 1024,
        packets: HE2_PKTS,
    },
    AudioCase {
        name: "he-aac-v2-explicit-aot29-output",
        asc: &[0xeb, 0x09, 0x88, 0x00],
        timescale: 48_000,
        mp4a_sample_rate: 48_000,
        sample_delta: 2048,
        mp4a_version: 0,
        expected_spp: 2048,
        packets: HE2_PKTS,
    },
];

fn build_audio_trak(case: &AudioCase, track_id: u32, stco_offset: u32) -> Vec<u8> {
    let n = case.packets.len() as u32;
    let total_ticks = n * case.sample_delta;
    let mut tkhd = u32s(&[0, 0, track_id, 0, total_ticks]);
    tkhd.extend([0u8; 8]);
    tkhd.extend(0u16.to_be_bytes());
    tkhd.extend(0u16.to_be_bytes());
    tkhd.extend(0x0100u16.to_be_bytes());
    tkhd.extend(0u16.to_be_bytes());
    tkhd.extend(u32s(&[
        0x00010000, 0, 0, 0, 0x00010000, 0, 0, 0, 0x40000000,
    ]));
    tkhd.extend(u32s(&[0, 0]));
    let tkhd = full(b"tkhd", 0, 7, &tkhd);

    let mut mdhd = u32s(&[0, 0, case.timescale, total_ticks]);
    mdhd.extend(0x55c4u16.to_be_bytes());
    mdhd.extend(0u16.to_be_bytes());
    let mdhd = full(b"mdhd", 0, 0, &mdhd);

    let mut hdlr = vec![0u8; 4];
    hdlr.extend_from_slice(b"soun");
    hdlr.extend([0u8; 12]);
    hdlr.extend_from_slice(b"SoundHandler\0");
    let hdlr = full(b"hdlr", 0, 0, &hdlr);

    let mut mp4a = vec![0u8; 28];
    mp4a[7] = 1;
    mp4a[8..10].copy_from_slice(&case.mp4a_version.to_be_bytes());
    mp4a[16..18].copy_from_slice(&2u16.to_be_bytes());
    mp4a[18..20].copy_from_slice(&16u16.to_be_bytes());
    mp4a[24..28].copy_from_slice(&(case.mp4a_sample_rate << 16).to_be_bytes());
    if case.mp4a_version == 1 {
        mp4a.extend([0u8; 16]);
    }
    mp4a.extend(build_esds(case.asc));
    let stsd = full(b"stsd", 0, 0, &[u32s(&[1]), bx(b"mp4a", &mp4a)].concat());
    let stts = full(b"stts", 0, 0, &u32s(&[1, n, case.sample_delta]));
    let stsc = full(b"stsc", 0, 0, &u32s(&[1, 1, n, 1]));
    let mut stsz = u32s(&[0, n]);
    for p in case.packets {
        stsz.extend((p.len() as u32).to_be_bytes());
    }
    let stsz = full(b"stsz", 0, 0, &stsz);
    let stco = full(b"stco", 0, 0, &u32s(&[1, stco_offset]));

    let url = full(b"url ", 0, 1, &[]);
    let dinf = bx(b"dinf", &full(b"dref", 0, 0, &[u32s(&[1]), url].concat()));
    let mut minf = full(b"smhd", 0, 0, &[0; 4]);
    minf.extend(dinf);
    minf.extend(bx(b"stbl", &[stsd, stts, stsc, stsz, stco].concat()));

    let mut mdia = mdhd;
    mdia.extend(hdlr);
    mdia.extend(bx(b"minf", &minf));

    let mut trak = tkhd;
    trak.extend(bx(b"mdia", &mdia));
    bx(b"trak", &trak)
}

fn shift_stco(data: &[u8], start: usize, end: usize, delta: isize) -> Vec<u8> {
    let mut out = Vec::new();
    for b in mp4::boxes(data, start, end).unwrap() {
        if matches!(&b.ty, b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl") {
            out.extend(bx(&b.ty, &shift_stco(data, b.payload, b.end, delta)));
        } else if b.is(b"stco") {
            let mut body = data[b.payload..b.end].to_vec();
            let count = u32::from_be_bytes(body[4..8].try_into().unwrap()) as usize;
            for i in 0..count {
                let at = 8 + i * 4;
                let v = u32::from_be_bytes(body[at..at + 4].try_into().unwrap()) as isize;
                body[at..at + 4].copy_from_slice(&((v + delta) as u32).to_be_bytes());
            }
            out.extend(bx(b"stco", &body));
        } else {
            out.extend_from_slice(&data[b.start..b.end]);
        }
    }
    out
}

/// Append a real audio track to `engine_support::video()` (5-frame H.264 MP4).
fn video_with_audio(case: &AudioCase) -> Vec<u8> {
    let src = video();
    let top = mp4::boxes(&src, 0, src.len()).unwrap();
    let ftyp = top.iter().find(|b| b.is(b"ftyp")).unwrap();
    let moov = top.iter().find(|b| b.is(b"moov")).unwrap();
    let mdat = top.iter().find(|b| b.is(b"mdat")).unwrap();

    let audio_bytes: Vec<u8> = case
        .packets
        .iter()
        .flat_map(|p| p.iter().copied())
        .collect();
    let dummy_audio = build_audio_trak(case, 2, 0);
    let moov_kids = mp4::boxes(&src, moov.payload, moov.end).unwrap();
    let mut base_moov = Vec::new();
    for c in &moov_kids {
        base_moov.extend_from_slice(&src[c.start..c.end]);
    }
    let new_moov_len = 8 + base_moov.len() + dummy_audio.len();
    let new_mdat_payload = (ftyp.end - ftyp.start) + new_moov_len + 8;
    let video_shift = new_mdat_payload as isize - mdat.payload as isize;
    let audio_offset = (new_mdat_payload + (mdat.end - mdat.payload)) as u32;

    let mut moov_body = Vec::new();
    for c in &moov_kids {
        if c.is(b"trak") {
            moov_body.extend(bx(
                b"trak",
                &shift_stco(&src, c.payload, c.end, video_shift),
            ));
        } else if c.is(b"mvhd") {
            let mut mvhd = src[c.payload..c.end].to_vec();
            let at = mvhd.len() - 4;
            mvhd[at..at + 4].copy_from_slice(&3u32.to_be_bytes());
            moov_body.extend(bx(b"mvhd", &mvhd));
        } else {
            moov_body.extend_from_slice(&src[c.start..c.end]);
        }
    }
    moov_body.extend(build_audio_trak(case, 2, audio_offset));
    let new_moov = bx(b"moov", &moov_body);
    assert_eq!(new_moov.len(), new_moov_len);

    let mut mdat_body = src[mdat.payload..mdat.end].to_vec();
    mdat_body.extend_from_slice(&audio_bytes);

    let mut out = src[ftyp.start..ftyp.end].to_vec();
    out.extend(new_moov);
    out.extend(bx(b"mdat", &mdat_body));
    out
}

#[test]
fn native_audio_failure_does_not_publish_a_live_photo() {
    let d = Dir::new("audio-refusal");
    let source = d.0.join("source.jpg");
    let bytes = motion(Cover::Time(800_000), Vendor::Google);
    std::fs::write(&source, &bytes).unwrap();
    let target = d.0.join("out.livephoto");
    let result = batch::convert(
        &RefuseAudio,
        &source,
        &target,
        &Default::default(),
        &StopToken::new(),
        false,
        &Default::default(),
    );
    assert!(result.unwrap_err().0.contains("音频解码"));
    assert!(!target.exists());
    assert_eq!(std::fs::read(&source).unwrap(), bytes);
}

#[test]
fn current_resume_succeeds_but_previous_audio_layout_requires_reconversion() {
    let d = Dir::new("audio-resume");
    let source = d.0.join("source.jpg");
    std::fs::write(&source, motion(Cover::Time(800_000), Vendor::Google)).unwrap();
    let target = d.0.join("out.livephoto");
    let run = || {
        batch::convert(
            &NoNative,
            &source,
            &target,
            &Default::default(),
            &StopToken::new(),
            false,
            &Default::default(),
        )
    };
    assert_eq!(run().unwrap()["status"], "converted");
    assert_eq!(run().unwrap()["status"], "resumed");
    let file = target.join("manifest.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    value["implementation"] = serde_json::json!("gui-native-1.1.8");
    std::fs::write(&file, serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(run().is_err());
}

#[test]
fn extended_aac_and_v1_mp4a_remux_and_roundtrip_losslessly() {
    for case in CASES {
        let mp4_bytes = video_with_audio(case);
        let mov = remux::remux_to_mov(&mp4_bytes, 0)
            .unwrap_or_else(|e| panic!("{}: remux_to_mov failed: {}", case.name, e.0));
        remux::check_remux(&mp4_bytes, &mov, 0)
            .unwrap_or_else(|e| panic!("{}: check_remux failed: {}", case.name, e.0));

        // Verify QuickTime v1 samplesPerPacket matches expected value.
        let movie = mp4::Movie::parse(&mov).unwrap();
        let soun = movie
            .tracks
            .iter()
            .find(|t| t.samples.handler == "soun")
            .unwrap();
        let mdia = mp4::boxes(&mov, soun.trak.payload, soun.trak.end)
            .unwrap()
            .into_iter()
            .find(|b| b.is(b"mdia"))
            .unwrap();
        let minf = mp4::boxes(&mov, mdia.payload, mdia.end)
            .unwrap()
            .into_iter()
            .find(|b| b.is(b"minf"))
            .unwrap();
        let stbl = mp4::boxes(&mov, minf.payload, minf.end)
            .unwrap()
            .into_iter()
            .find(|b| b.is(b"stbl"))
            .unwrap();
        let stsd = mp4::boxes(&mov, stbl.payload, stbl.end)
            .unwrap()
            .into_iter()
            .find(|b| b.is(b"stsd"))
            .unwrap();
        let entry = &mp4::boxes(&mov, stsd.payload + 8, stsd.end).unwrap()[0];
        let spp = u32::from_be_bytes(mov[entry.start + 36..entry.start + 40].try_into().unwrap());
        assert_eq!(spp, case.expected_spp, "{}: samplesPerPacket", case.name);

        // Lossless MOV -> MP4 round-trip retains exact audio samples and esds.
        let back = remux::remux_to_mp4(&mov)
            .unwrap_or_else(|e| panic!("{}: remux_to_mp4 failed: {}", case.name, e.0));
        remux::check_remux(&mp4_bytes, &back, 0)
            .unwrap_or_else(|e| panic!("{}: roundtrip check failed: {}", case.name, e.0));
    }
}

#[cfg(target_vendor = "apple")]
#[test]
fn apple_native_audio_decodes_extended_aac_and_v1_huawei_motion_photos() {
    use momentstays_core::engine::Gray;
    use momentstays_core::model::{self, MotionModel};
    use momentstays_core::platform::SystemNative;
    let d = Dir::new("apple-aac-variants");
    let still = SystemNative
        .encode_gray_jpeg(
            &Gray {
                width: 16,
                height: 16,
                stride: 16,
                pixels: vec![128; 256],
            },
            1.0,
        )
        .unwrap();
    for case in CASES {
        let motion_bytes = model::write(
            &MotionModel {
                still: still.clone(),
                video: video_with_audio(case),
                cover: Cover::Frame(2),
                source_format: "huawei-honor".into(),
            },
            Vendor::Huawei,
        )
        .unwrap();
        let source = d.0.join(format!("{}.jpg", case.name));
        let target = d.0.join(format!("{}.livephoto", case.name));
        std::fs::write(&source, &motion_bytes).unwrap();
        let result = batch::convert(
            &SystemNative,
            &source,
            &target,
            &Default::default(),
            &StopToken::new(),
            false,
            &Default::default(),
        )
        .unwrap_or_else(|e| panic!("{}: Apple batch::convert failed: {}", case.name, e.0));
        assert_eq!(result["status"], "converted", "{}", case.name);
        assert_eq!(
            result["timing"]["audio_native_decode"], "completed",
            "{}",
            case.name
        );
    }
}
