//! AAC sample-description adaptation. Compressed samples and ESDS bytes stay intact.
use super::*;

fn unsupported<T>() -> Result<T> {
    fail_as(
        ErrorKind::Unsupported,
        "AAC 音频描述不受支持，未丢弃音轨或重新编码",
    )
}

fn descriptor(data: &[u8], tag: u8) -> Result<&[u8]> {
    let mut at = 0;
    let mut found = None;
    while at < data.len() {
        let kind = data[at];
        at += 1;
        let mut size = 0usize;
        let mut ended = false;
        for _ in 0..4 {
            let Some(&b) = data.get(at) else {
                return unsupported();
            };
            at += 1;
            size = (size << 7) | (b & 127) as usize;
            if b & 128 == 0 {
                ended = true;
                break;
            }
        }
        if !ended || size > data.len() - at {
            return unsupported();
        }
        if kind == tag {
            if found.is_some() {
                return unsupported();
            }
            found = Some(&data[at..at + size]);
        }
        at += size;
    }
    found.ok_or_else(|| crate::Error::new("AAC 缺少解码配置"))
}

/// ISO/IEC 14496-3 Table 1.18 sampling frequency index table (indices 0..=12).
const SAMPLE_RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len() * 8 - self.bit
    }

    fn read(&mut self, n: usize) -> Result<u32> {
        if n > 32 || n > self.remaining() {
            return unsupported();
        }
        let mut v = 0u32;
        for i in self.bit..self.bit + n {
            v = (v << 1) | ((self.data[i / 8] >> (7 - i % 8)) & 1) as u32;
        }
        self.bit += n;
        Ok(v)
    }

    fn read_sample_rate(&mut self) -> Result<u32> {
        let index = self.read(4)? as usize;
        if index == 15 {
            let rate = self.read(24)?;
            if rate == 0 {
                return unsupported();
            }
            Ok(rate)
        } else if let Some(&rate) = SAMPLE_RATES.get(index) {
            Ok(rate)
        } else {
            unsupported()
        }
    }

    fn remaining_all_zero(&self) -> bool {
        (self.bit..self.data.len() * 8).all(|i| ((self.data[i / 8] >> (7 - i % 8)) & 1) == 0)
    }
}

fn packet_frames(esds: &[u8], track_timescale: u32, mp4a_sample_rate: u32) -> Result<u32> {
    let es = descriptor(
        esds.get(4..)
            .ok_or_else(|| crate::Error::new("esds 被截断"))?,
        3,
    )?;
    if es.len() < 3 {
        return unsupported();
    }
    let flags = es[2];
    let mut at = 3 + usize::from(flags & 128 != 0) * 2;
    if flags & 64 != 0 {
        let Some(&len) = es.get(at) else {
            return unsupported();
        };
        at += 1 + len as usize;
    }
    at += usize::from(flags & 32 != 0) * 2;
    let config = descriptor(
        es.get(at..)
            .ok_or_else(|| crate::Error::new("ES 描述被截断"))?,
        4,
    )?;
    if config.len() < 13 || config[0] != 0x40 || config[1] >> 2 != 5 {
        return unsupported();
    }
    let asc = descriptor(&config[13..], 5)?;
    let mut bits = BitReader::new(asc);

    // ISO/IEC 14496-3 §1.6.2.1 AudioSpecificConfig:
    // support GA AAC Main/LC/SSR/LTP (AOT 1..=4), explicit SBR (AOT 5) and
    // explicit PS (AOT 29), plus backward-compatible 0x2b7 SBR (sbrPresentFlag
    // 0 or 1) and 0x548 PS sync extensions. Refuse unknown AOTs/extensions.
    let mut aot = bits.read(5)?;
    let core_rate = bits.read_sample_rate()?;
    let channels = bits.read(4)?;
    if channels == 0 || channels > 7 {
        return unsupported();
    }

    let mut sbr_present = false;
    let mut ps_present = false;
    let mut ext_rate: Option<u32> = None;
    let explicit_sbr = matches!(aot, 5 | 29);
    if explicit_sbr {
        sbr_present = true;
        if aot == 29 {
            ps_present = true;
        }
        ext_rate = Some(bits.read_sample_rate()?);
        aot = bits.read(5)?;
    }

    // Core GASpecificConfig for MPEG-4 GA AAC Main/LC/SSR/LTP:
    // use the original frameLengthFlag, never infer packet size from a
    // possibly trimmed last sample duration.
    if !matches!(aot, 1..=4) {
        return unsupported();
    }
    let core_frames = if bits.read(1)? == 0 { 1024 } else { 960 };
    if bits.read(1)? != 0 || bits.read(1)? != 0 {
        return unsupported();
    }

    // Backward-compatible explicit signaling (only when not already explicit SBR/PS).
    if !explicit_sbr && !bits.remaining_all_zero() {
        if bits.remaining() < 16 || bits.read(11)? != 0x2b7 {
            return unsupported();
        }
        let ext_aot = bits.read(5)?;
        if ext_aot != 5 {
            return unsupported();
        }
        if bits.read(1)? == 1 {
            sbr_present = true;
            ext_rate = Some(bits.read_sample_rate()?);
            if !bits.remaining_all_zero() {
                if bits.remaining() < 12 || bits.read(11)? != 0x548 {
                    return unsupported();
                }
                ps_present = bits.read(1)? == 1;
            }
        }
    }

    if !bits.remaining_all_zero() {
        return unsupported();
    }
    if ps_present && channels != 1 {
        return unsupported();
    }

    if sbr_present {
        let Some(ext) = ext_rate else {
            return unsupported();
        };
        if ext == core_rate {
            return Ok(core_frames);
        }
        if core_rate.checked_mul(2) != Some(ext) {
            return unsupported();
        }
        // Dual-rate SBR (ext == 2 * core): match QuickTime SoundSampleDescription
        // v1 samplesPerPacket to the container's media timescale / sample rate
        // domain (core-rate container uses core_frames; output-rate uses 2x).
        if track_timescale == ext {
            return Ok(core_frames * 2);
        }
        if track_timescale == core_rate {
            return Ok(core_frames);
        }
        if mp4a_sample_rate == ext {
            return Ok(core_frames * 2);
        }
        if mp4a_sample_rate == core_rate {
            return Ok(core_frames);
        }
        return Ok(core_frames * 2);
    }

    Ok(core_frames)
}

fn children_at(raw: &[u8]) -> Result<usize> {
    if raw.len() < 36 {
        return unsupported();
    }
    match crate::binary::be(raw, 16, 2)? {
        0 => Ok(36),
        1 if raw.len() >= 52 => Ok(52),
        _ => unsupported(),
    }
}

fn quicktime_entry(raw: &[u8], track_timescale: u32) -> Result<Vec<u8>> {
    if raw.get(4..8) != Some(b"mp4a") {
        return Ok(raw.to_vec());
    }
    let at = children_at(raw)?;
    let children = mp4::boxes(raw, at, raw.len())?;
    let waves: Vec<_> = children.iter().filter(|b| b.is(b"wave")).collect();
    let configs: Vec<_> = children.iter().filter(|b| b.is(b"esds")).collect();
    if !waves.is_empty() {
        if waves.len() != 1 || !configs.is_empty() || at != 52 {
            return unsupported();
        }
        return Ok(raw.to_vec()); // Already a QuickTime sound description.
    }
    if configs.len() != 1 {
        return unsupported();
    }
    let config = configs[0];
    let mp4a_sample_rate = crate::binary::be(raw, 32, 2)? as u32;
    let frames = packet_frames(
        &raw[config.payload..config.end],
        track_timescale,
        mp4a_sample_rate,
    )?;
    if at == 52 {
        // ISO/IEC 14496-12 AudioSampleEntryV1 (version=1, direct esds, no wave).
        let compression_id = crate::binary::be(raw, 28, 2)? as u16 as i16;
        let packet_size = crate::binary::be(raw, 30, 2)?;
        let v1_samples = crate::binary::be(raw, 36, 4)? as u32;
        let v1_bytes_per_sample = crate::binary::be(raw, 48, 4)? as u32;
        if (compression_id != 0 && compression_id != -2)
            || packet_size != 0
            || (v1_samples != 0 && v1_samples != frames)
            || raw[40..48] != [0; 8]
            || (v1_bytes_per_sample != 0 && v1_bytes_per_sample != 2)
        {
            return unsupported();
        }
    }
    let mut body = raw[8..36].to_vec();
    body[8..10].copy_from_slice(&1u16.to_be_bytes());
    body[20..22].copy_from_slice(&(-2i16).to_be_bytes());
    body[22..24].fill(0);
    body.extend(frames.to_be_bytes());
    body.extend([0; 8]); // variable bytes per packet/frame
    body.extend(2u32.to_be_bytes());
    let mut wave = bx(b"frma", b"mp4a");
    wave.extend(bx(b"mp4a", &[0; 4]));
    wave.extend_from_slice(&raw[config.start..config.end]);
    wave.extend(bx(&[0; 4], &[]));
    body.extend(bx(b"wave", &wave));
    for c in children.iter().filter(|c| !c.is(b"esds")) {
        body.extend_from_slice(&raw[c.start..c.end]);
    }
    Ok(bx(b"mp4a", &body))
}

pub(super) fn quicktime_descriptions(table: &[u8], track_timescale: u32) -> Result<Vec<u8>> {
    let entries = mp4::boxes(table, 16, table.len())?;
    if crate::binary::be(table, 12, 4)? != entries.len() {
        return unsupported();
    }
    let mut body = u32b(entries.len() as u32).to_vec();
    for e in entries {
        body.extend(quicktime_entry(&table[e.start..e.end], track_timescale)?);
    }
    Ok(full(b"stsd", 0, 0, &body))
}

pub(super) fn iso_description(raw: &[u8]) -> Result<Vec<u8>> {
    let at = children_at(raw)?;
    if at == 36 {
        return Ok(raw.to_vec());
    }
    let children = mp4::boxes(raw, at, raw.len())?;
    let waves: Vec<_> = children.iter().filter(|c| c.is(b"wave")).collect();
    if waves.is_empty() {
        return Ok(raw.to_vec());
    }
    if waves.len() != 1 {
        return unsupported();
    }
    let wave = waves[0];
    let items = mp4::boxes(raw, wave.payload, wave.end)?;
    let configs: Vec<_> = items.iter().filter(|c| c.is(b"esds")).collect();
    if configs.len() != 1
        || items
            .iter()
            .any(|c| ![b"frma", b"mp4a", b"esds", &[0; 4]].iter().any(|t| c.is(t)))
    {
        return unsupported();
    }
    let mut body = raw[8..36].to_vec();
    body[8..10].fill(0);
    body[20..24].fill(0);
    body.extend_from_slice(&raw[configs[0].start..configs[0].end]);
    for c in children.iter().filter(|c| !c.is(b"wave")) {
        body.extend_from_slice(&raw[c.start..c.end]);
    }
    Ok(bx(b"mp4a", &body))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn esds_for(asc: &[u8]) -> Vec<u8> {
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
            3,
            0xe8,
            0,
            0,
            3,
            0xe8,
            0,
        ];
        dec_cfg.extend_from_slice(&dec_spec);
        let sl = [6u8, 1, 2];
        let mut es = vec![3, (3 + dec_cfg.len() + sl.len()) as u8, 0, 0, 0];
        es.extend_from_slice(&dec_cfg);
        es.extend_from_slice(&sl);
        full(b"esds", 0, 0, &es)
    }

    fn entry_with(
        asc: &[u8],
        sample_rate: u32,
        channels: u16,
        version: u16,
        v1_ext: Option<[u8; 16]>,
        extra_children: &[u8],
    ) -> Vec<u8> {
        let mut p = vec![0; 28];
        p[7] = 1;
        p[8..10].copy_from_slice(&version.to_be_bytes());
        p[16..18].copy_from_slice(&channels.to_be_bytes());
        p[19] = 16;
        p[24..28].copy_from_slice(&((sample_rate & 0xffff) << 16).to_be_bytes());
        if let Some(ext) = v1_ext {
            p.extend_from_slice(&ext);
        }
        p.extend(esds_for(asc));
        p.extend_from_slice(extra_children);
        bx(b"mp4a", &p)
    }

    fn entry(asc: &[u8]) -> Vec<u8> {
        entry_with(asc, 48_000, 2, 0, None, &[])
    }

    #[test]
    fn aac_description_roundtrip_retains_original_decoder_configuration() {
        for (asc, frames) in [
            (&[0x11u8, 0x90][..], 1024u32),
            (&[0x11u8, 0x94][..], 960),
            // Standard FFmpeg / OpenHarmony 5-byte AAC-LC with 0x2b7 sbrPresentFlag=0.
            (&[0x11u8, 0x90, 0x56, 0xe5, 0x00][..], 1024),
            (&[0x11u8, 0x94, 0x56, 0xe5, 0x00][..], 960),
            // 96 kHz AAC-LC with 0x2b7 sbrPresentFlag=0.
            (&[0x10u8, 0x10, 0x56, 0xe5, 0x00][..], 1024),
        ] {
            let original = entry(asc);
            let qt = quicktime_entry(&original, 48_000).unwrap();
            assert_eq!(&qt[16..18], &1u16.to_be_bytes());
            assert_eq!(&qt[36..40], &frames.to_be_bytes());
            assert_eq!(quicktime_entry(&qt, 48_000).unwrap(), qt);
            assert_eq!(iso_description(&qt).unwrap(), original);
        }
    }

    #[test]
    fn he_aac_backward_compatible_and_explicit_signaling_match_timescale() {
        // Backward-compatible HE-AAC v1 (24kHz core -> 48kHz SBR, 1024 / 960).
        let he1_1024 = entry_with(&[0x13, 0x10, 0x56, 0xe5, 0x98], 24_000, 2, 0, None, &[]);
        let qt_core = quicktime_entry(&he1_1024, 24_000).unwrap();
        assert_eq!(&qt_core[36..40], &1024u32.to_be_bytes());
        assert_eq!(iso_description(&qt_core).unwrap(), he1_1024);

        let qt_out = quicktime_entry(&he1_1024, 48_000).unwrap();
        assert_eq!(&qt_out[36..40], &2048u32.to_be_bytes());
        assert_eq!(iso_description(&qt_out).unwrap(), he1_1024);

        let he1_960 = entry_with(&[0x13, 0x14, 0x56, 0xe5, 0x98], 24_000, 2, 0, None, &[]);
        assert_eq!(
            &quicktime_entry(&he1_960, 24_000).unwrap()[36..40],
            &960u32.to_be_bytes()
        );
        assert_eq!(
            &quicktime_entry(&he1_960, 48_000).unwrap()[36..40],
            &1920u32.to_be_bytes()
        );

        // Single-rate SBR (48kHz core -> 48kHz ext): always core_frames (1024).
        let single_rate = entry_with(&[0x11, 0x90, 0x56, 0xe5, 0x98], 48_000, 2, 0, None, &[]);
        let qt_sr = quicktime_entry(&single_rate, 48_000).unwrap();
        assert_eq!(&qt_sr[36..40], &1024u32.to_be_bytes());
        assert_eq!(iso_description(&qt_sr).unwrap(), single_rate);

        // Backward-compatible HE-AAC v2 (24kHz mono core -> 48kHz SBR + 0x548 PS=1).
        let he2 = entry_with(
            &[0x13, 0x08, 0x56, 0xe5, 0x9d, 0x48, 0x80],
            24_000,
            2,
            0,
            None,
            &[],
        );
        let qt_he2_core = quicktime_entry(&he2, 24_000).unwrap();
        assert_eq!(&qt_he2_core[36..40], &1024u32.to_be_bytes());
        assert_eq!(iso_description(&qt_he2_core).unwrap(), he2);
        let qt_he2_out = quicktime_entry(&he2, 48_000).unwrap();
        assert_eq!(&qt_he2_out[36..40], &2048u32.to_be_bytes());

        // Explicit AOT=5 (SBR: 24kHz stereo -> 48kHz, core AOT=2, frameLen=0).
        let exp5 = entry_with(&[0x2b, 0x11, 0x88, 0x00], 24_000, 2, 0, None, &[]);
        let qt_exp5_core = quicktime_entry(&exp5, 24_000).unwrap();
        assert_eq!(&qt_exp5_core[36..40], &1024u32.to_be_bytes());
        assert_eq!(iso_description(&qt_exp5_core).unwrap(), exp5);
        let qt_exp5_out = quicktime_entry(&exp5, 48_000).unwrap();
        assert_eq!(&qt_exp5_out[36..40], &2048u32.to_be_bytes());

        // Explicit AOT=29 (PS: 24kHz mono -> 48kHz, core AOT=2, frameLen=0).
        let exp29 = entry_with(&[0xeb, 0x09, 0x88, 0x00], 24_000, 2, 0, None, &[]);
        let qt_exp29_core = quicktime_entry(&exp29, 24_000).unwrap();
        assert_eq!(&qt_exp29_core[36..40], &1024u32.to_be_bytes());
        assert_eq!(iso_description(&qt_exp29_core).unwrap(), exp29);
        let qt_exp29_out = quicktime_entry(&exp29, 48_000).unwrap();
        assert_eq!(&qt_exp29_out[36..40], &2048u32.to_be_bytes());
    }

    #[test]
    fn iso_audio_sample_entry_v1_without_wave_is_adapted_and_roundtrips() {
        let asc = [0x11u8, 0x90, 0x56, 0xe5, 0x00];
        let btrt = bx(b"btrt", &[0; 12]);
        let iso_v1 = entry_with(&asc, 48_000, 2, 1, Some([0; 16]), &btrt);
        let qt = quicktime_entry(&iso_v1, 48_000).unwrap();
        assert_eq!(&qt[16..18], &1u16.to_be_bytes());
        assert_eq!(&qt[28..30], &(-2i16).to_be_bytes());
        assert_eq!(&qt[36..40], &1024u32.to_be_bytes());
        assert_eq!(quicktime_entry(&qt, 48_000).unwrap(), qt);
        let expected_v0 = entry_with(&asc, 48_000, 2, 0, None, &btrt);
        assert_eq!(iso_description(&qt).unwrap(), expected_v0);

        // Non-zero bytes_per_packet in v1 is rejected rather than guessed.
        let mut bad_v1 = [0u8; 16];
        bad_v1[4..8].copy_from_slice(&4u32.to_be_bytes());
        let bad = entry_with(&asc, 48_000, 2, 1, Some(bad_v1), &[]);
        assert!(quicktime_entry(&bad, 48_000).is_err());

        // Conflicting samples_per_packet in v1 is rejected.
        let mut conflict_v1 = [0u8; 16];
        conflict_v1[0..4].copy_from_slice(&960u32.to_be_bytes());
        let conflict = entry_with(&asc, 48_000, 2, 1, Some(conflict_v1), &[]);
        assert!(quicktime_entry(&conflict, 48_000).is_err());
    }

    #[test]
    fn malformed_or_unknown_aac_configuration_is_not_silently_copied() {
        let original = entry(&[0x11, 0x90]);
        for n in 8..original.len() {
            assert!(quicktime_entry(&original[..n], 48_000).is_err());
        }
        // Unknown AOT, unknown syncExtensionType, unknown extAOT (22), trailing non-zero bits,
        // bad SBR ratio (24k -> 44.1k), PS with stereo core, explicit AOT=5 with invalid core AOT.
        for bad_asc in [
            &[0xf9u8, 0x90][..],
            &[0x11, 0x90, 0x56, 0xc5, 0x00][..], // syncExt 0x2b6 != 0x2b7
            &[0x11, 0x90, 0x56, 0xf6, 0x00][..], // syncExt 0x2b7, extAOT 22 != 5
            &[0x11, 0x90, 0x56, 0xe5, 0x01][..], // non-zero trailing bit after sbrPresentFlag=0
            &[0x13, 0x10, 0x56, 0xe5, 0xa0][..], // 24k -> 44.1k invalid SBR ratio
            &[0x13, 0x10, 0x56, 0xe5, 0x9d, 0x48, 0x80][..], // PS with 2ch core
            &[0xeb, 0x11, 0x88, 0x00][..],       // explicit AOT=29 with 2ch core
            &[0x2b, 0x11, 0xdc, 0x00][..],       // explicit AOT=5 with core AOT=23
            &[0x13, 0x08, 0x56, 0xe5, 0x9d, 0x49, 0x80][..], // bad second syncExt 0x549
            &[0x13, 0x08, 0x56, 0xe5, 0x9d, 0x48, 0x81][..], // trailing garbage after PS
        ] {
            assert!(
                quicktime_entry(&entry(bad_asc), 48_000).is_err(),
                "expected refusal for ASC {bad_asc:02x?}"
            );
        }
        let mut qt = quicktime_entry(&original, 48_000).unwrap();
        let at = qt.windows(4).position(|w| w == b"frma").unwrap();
        qt[at..at + 4].copy_from_slice(b"oops");
        assert!(iso_description(&qt).is_err());
    }

    #[test]
    fn non_aac_sound_description_stays_byte_identical() {
        let raw = bx(b"lpcm", &[0; 64]);
        assert_eq!(quicktime_entry(&raw, 48_000).unwrap(), raw);
    }
}
