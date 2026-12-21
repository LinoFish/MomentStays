//! Synthetic MP4/MOV integration tests for `engine::decisions::track_info`:
//! AAC 2112-sample priming edit-lists, non-integer-tick timed-metadata empty
//! edits, and video edit-list presentation timelines.

use momentstays_core::engine::decisions::track_info::{json, track_info};
use sha2::{Digest, Sha256};

fn bx(t: &str, payload: &[u8]) -> Vec<u8> {
    let mut v = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend(t.as_bytes());
    v.extend(payload);
    v
}

fn full(t: &str, version: u8, body: &[u8]) -> Vec<u8> {
    let mut p = vec![version, 0, 0, 0];
    p.extend(body);
    bx(t, &p)
}

fn u32s(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_be_bytes()).collect()
}

fn mvhd(movie_timescale: u32) -> Vec<u8> {
    // version 0: creation(4), modification(4), timescale(4), duration(4), rest(80)
    let mut body = u32s(&[0, 0, movie_timescale, 0]);
    body.extend([0u8; 80]);
    full("mvhd", 0, &body)
}

fn mdhd(timescale: u32) -> Vec<u8> {
    let mut body = u32s(&[0, 0, timescale, 0]);
    body.extend([0u8; 4]);
    full("mdhd", 0, &body)
}

fn hdlr(kind: &str) -> Vec<u8> {
    let mut body = vec![0u8; 4];
    body.extend(kind.as_bytes());
    body.extend([0u8; 12]);
    full("hdlr", 0, &body)
}

fn edts(entries: &[(u32, i32)]) -> Vec<u8> {
    let mut body = u32s(&[entries.len() as u32]);
    for &(dur, media) in entries {
        body.extend(dur.to_be_bytes());
        body.extend(media.to_be_bytes());
        body.extend(1u16.to_be_bytes()); // media_rate_integer = 1
        body.extend(0u16.to_be_bytes()); // media_rate_fraction = 0
    }
    bx("edts", &full("elst", 0, &body))
}

struct SyntheticTrack<'a> {
    handler: &'a str,
    codec: &'a str,
    timescale: u32,
    sample_count: u32,
    sample_delta: u32,
    sample_bytes: Vec<u8>,
    edits: Option<Vec<(u32, i32)>>,
}

fn build_mp4(movie_timescale: u32, tracks: &[SyntheticTrack<'_>]) -> Vec<u8> {
    // Place mdat right after ftyp so chunk offsets are known up front.
    let ftyp = bx("ftyp", b"isom\0\0\x02\0isom");
    let mut mdat_payload = Vec::new();
    let mut offsets = Vec::with_capacity(tracks.len());
    let mdat_data_start = ftyp.len() + 8;
    for track in tracks {
        offsets.push((mdat_data_start + mdat_payload.len()) as u32);
        for _ in 0..track.sample_count {
            mdat_payload.extend(&track.sample_bytes);
        }
    }
    let mdat = bx("mdat", &mdat_payload);

    let mut moov_body = mvhd(movie_timescale);
    for (track, &offset) in tracks.iter().zip(&offsets) {
        let mut stsd_body = u32s(&[1]);
        stsd_body.extend(bx(track.codec, &[]));
        let mut stbl = full("stsd", 0, &stsd_body);
        stbl.extend(full(
            "stts",
            0,
            &u32s(&[1, track.sample_count, track.sample_delta]),
        ));
        stbl.extend(full("stsc", 0, &u32s(&[1, 1, track.sample_count, 1])));
        stbl.extend(full(
            "stsz",
            0,
            &u32s(&[track.sample_bytes.len() as u32, track.sample_count]),
        ));
        stbl.extend(full("stco", 0, &u32s(&[1, offset])));

        let minf = bx("minf", &bx("stbl", &stbl));
        let mut mdia_body = mdhd(track.timescale);
        mdia_body.extend(hdlr(track.handler));
        mdia_body.extend(minf);

        let mut trak_body = Vec::new();
        if let Some(edits) = &track.edits {
            trak_body.extend(edts(edits));
        }
        trak_body.extend(bx("mdia", &mdia_body));
        moov_body.extend(bx("trak", &trak_body));
    }

    let mut out = ftyp;
    out.extend(mdat);
    out.extend(bx("moov", &moov_body));
    out
}

#[test]
fn aac_2112_sample_priming_edit_list_synthetic_mp4() {
    let payload = vec![0xAAu8, 0xBB, 0xCC, 0xDD];
    let mp4 = build_mp4(
        600,
        &[SyntheticTrack {
            handler: "soun",
            codec: "mp4a",
            timescale: 44100,
            sample_count: 46,
            sample_delta: 1024,
            sample_bytes: payload.clone(),
            // 1.0 s (600/600) starting at media_time = 2112 priming samples.
            edits: Some(vec![(600, 2112)]),
        }],
    );

    let tracks = track_info(&mp4).expect("parse synthetic AAC MP4");
    assert_eq!(tracks.len(), 1);
    let audio = &tracks[0];
    assert_eq!(audio.handler, "soun");
    assert_eq!(audio.timescale, 44100);
    assert_eq!(audio.presented_timescale, 44100);
    assert_eq!(audio.media_pts.len(), 46);
    assert_eq!(audio.presented_pts[0], None); // 0 < 2112
    assert_eq!(audio.presented_pts[1], None); // 1024 < 2112
    assert_eq!(audio.presented_pts[2], None); // 2048 < 2112
    assert_eq!(audio.presented_pts[3], Some(960)); // 3072 - 2112
    assert_eq!(audio.presented_pts[45], Some(43968)); // 46080 - 2112 < 44100

    let mut expected_hash = Sha256::new();
    for _ in 0..46 {
        expected_hash.update(&payload);
    }
    assert_eq!(
        audio.sha256,
        momentstays_core::hex(&expected_hash.finalize())
    );
}

#[test]
fn aac_2112_priming_behind_non_integer_empty_edit() {
    let mp4 = build_mp4(
        1000,
        &[SyntheticTrack {
            handler: "soun",
            codec: "mp4a",
            timescale: 44100,
            sample_count: 10,
            sample_delta: 1024,
            sample_bytes: vec![0x11, 0x22],
            // 333/1000 s empty edit + 1000/1000 s priming edit at media_time = 2112.
            edits: Some(vec![(333, -1), (1000, 2112)]),
        }],
    );

    let tracks = track_info(&mp4).expect("parse shifted priming AAC MP4");
    let audio = &tracks[0];
    assert_eq!(audio.timescale, 44100);
    assert_eq!(audio.presented_timescale, 441_000);
    assert_eq!(audio.presented_pts[0..3], [None, None, None]);
    // 333/1000 + (3072 - 2112)/44100 = 156453 / 441000 exact.
    assert_eq!(audio.presented_pts[3], Some(156_453));
}

#[test]
fn timed_metadata_non_integer_tick_empty_edits_exact() {
    // Mirrors Live Photo MOV timed-metadata tracks from fractional & variable clips.
    let mp4 = build_mp4(
        30000,
        &[
            SyntheticTrack {
                handler: "meta",
                codec: "mebx",
                timescale: 600,
                sample_count: 1,
                sample_delta: 1,
                sample_bytes: vec![1, 2, 3, 4],
                // 0.400400 s = 12012/30000 s (240.24 ticks at 600 Hz).
                edits: Some(vec![(12012, -1), (50, 0)]),
            },
            SyntheticTrack {
                handler: "meta",
                codec: "mebx",
                timescale: 600,
                sample_count: 1,
                sample_delta: 1,
                sample_bytes: vec![5, 6, 7, 8],
                // 0.533300 s = 15999/30000 s (319.98 ticks at 600 Hz).
                edits: Some(vec![(15999, -1), (50, 0)]),
            },
        ],
    );

    let tracks = track_info(&mp4).expect("parse timed-metadata MP4");
    assert_eq!(tracks.len(), 2);

    // Track 0: 12012/30000 = 1001/2500 -> lcm(600, 2500) = 15000 -> 6006/15000 exact.
    assert_eq!(tracks[0].timescale, 600);
    assert_eq!(tracks[0].presented_timescale, 15000);
    assert_eq!(tracks[0].presented_pts, vec![Some(6006)]);
    assert_eq!(6006i128 * 30000, 12012i128 * 15000);

    // Track 1: 15999/30000 = 5333/10000 -> lcm(600, 10000) = 30000 -> 15999/30000 exact.
    assert_eq!(tracks[1].timescale, 600);
    assert_eq!(tracks[1].presented_timescale, 30000);
    assert_eq!(tracks[1].presented_pts, vec![Some(15999)]);

    let encoded = json(&tracks);
    assert_eq!(encoded[0]["presented_timescale"], 15000);
    assert_eq!(encoded[0]["presented_pts"][0], 6006);
    assert_eq!(encoded[1]["presented_timescale"], 30000);
    assert_eq!(encoded[1]["presented_pts"][0], 15999);
}
