//! Per-track sample facts from MP4/MOV bytes: the platform-independent part
//! of Swift `MotionLive.trackInfo` (AVAssetReader) and of the timeline math
//! in `MotionPreviewSession.prepare`.
//!
//! Swift reads compressed packets through AVAssetReader; here the sample
//! tables are read directly. Timestamps are given both in the media
//! timeline (`timescale`) and mapped through the track's edit list
//! (`presented_timescale`, exact rational common timescale with the edit
//! list's movie-timescale offsets, matching CoreMedia `AVAssetTrack.segments`
//! including AAC priming edit-lists and non-integer-tick empty edits on
//! timed-metadata tracks). Checked against AVFoundation by
//! `apple/macos/scripts/check_core_decisions.py`.
use crate::mp4::{self, Movie};
use crate::{fail, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq)]
pub struct TrackInfo {
    pub handler: String,
    pub timescale: u32,
    /// Exact timescale of `presented_pts`: equals `timescale` whenever every
    /// non-empty edit's movie-timeline start aligns to whole track ticks;
    /// otherwise the minimal common timescale (within `i32::MAX` for
    /// CoreMedia `CMTimeScale` compatibility) that represents every mapped
    /// presentation timestamp without truncation.
    pub presented_timescale: u32,
    /// Decode order, like AVAssetReader output.
    pub media_pts: Vec<i64>,
    /// Edit-list mapped presentation time in `presented_timescale` units;
    /// None when the media time falls in no (or more than one) non-empty edit.
    pub presented_pts: Vec<Option<i64>>,
    pub durations: Vec<u64>,
    pub sizes: Vec<usize>,
    /// SHA-256 of the compressed sample bytes in decode order (Swift `hash`).
    pub sha256: String,
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

fn lcm_u128(a: u128, b: u128) -> Option<u128> {
    if a == 0 || b == 0 {
        return Some(0);
    }
    let g = gcd_u128(a, b);
    (a / g).checked_mul(b)
}

/// Minimal common timescale (<= `i32::MAX`) that represents every edit-list
/// mapped timestamp of a track without truncation. Returns `track_ts` when
/// there are no edits, when every non-empty edit starts on a whole track tick,
/// or if the exact LCM would exceed `i32::MAX`.
pub fn presented_timescale(edits: Option<&[(i64, i64)]>, track_ts: u32, movie_ts: u32) -> u32 {
    if track_ts == 0 || movie_ts == 0 {
        return track_ts;
    }
    let Some(edits) = edits else {
        return track_ts;
    };
    let mut scale = track_ts as u128;
    let mts = movie_ts as u128;
    let mut start_movie = 0i128;
    for &(dur, media) in edits {
        if media >= 0 && dur > 0 && start_movie != 0 {
            let g = gcd_u128(start_movie.unsigned_abs(), mts);
            let reduced_den = mts / g;
            match lcm_u128(scale, reduced_den) {
                Some(next) if next <= i32::MAX as u128 => scale = next,
                _ => return track_ts,
            }
        }
        start_movie += dur as i128;
    }
    scale as u32
}

/// Map media time `t` (track units) through `edits` (movie-timescale
/// durations, track-timescale media times) into `out_ts` units, like
/// `CMTimeMapTimeFromRangeToRange` over `AVAssetTrack.segments`.
pub fn present_in_scale(
    t: i64,
    edits: Option<&[(i64, i64)]>,
    track_ts: u32,
    movie_ts: u32,
    out_ts: u32,
) -> Option<i64> {
    if track_ts == 0 || out_ts == 0 {
        return None;
    }
    let (ts, ots) = (track_ts as i128, out_ts as i128);
    let Some(edits) = edits else {
        let v = (t as i128) * ots / ts;
        return i64::try_from(v).ok();
    };
    if movie_ts == 0 {
        return None;
    }
    let mts = movie_ts as i128;
    let mut start_movie = 0i128;
    let mut hits = Vec::new();
    for &(dur, media) in edits {
        let dur = dur as i128;
        if media >= 0 && dur > 0 {
            let from = media as i128;
            let to = from * mts + dur * ts; // in track·movie units
            if from * mts <= (t as i128) * mts && (t as i128) * mts < to {
                // presented = start_movie / mts + (t - from) / ts, in out_ts units.
                // When out_ts = presented_timescale(...), both terms are exact integers.
                let start_scaled = start_movie * ots / mts;
                let offset_scaled = (t as i128 - from) * ots / ts;
                hits.push(start_scaled + offset_scaled);
            }
        }
        start_movie += dur;
    }
    (hits.len() == 1)
        .then(|| i64::try_from(hits[0]).ok())
        .flatten()
}

/// Map media time `t` (track units) through `edits` (movie-timescale
/// durations, track-timescale media times) in track units.
pub fn present(t: i64, edits: Option<&[(i64, i64)]>, track_ts: u32, movie_ts: u32) -> Option<i64> {
    present_in_scale(t, edits, track_ts, movie_ts, track_ts)
}

pub fn track_info(d: &[u8]) -> Result<Vec<TrackInfo>> {
    from_movie(d, &Movie::parse(d)?)
}

pub(crate) fn from_movie(d: &[u8], movie: &Movie) -> Result<Vec<TrackInfo>> {
    let mut out = Vec::new();
    for t in &movie.tracks {
        let edits = mp4::edit_list(d, &t.trak)?;
        let mut hash = Sha256::new();
        for s in &t.samples.samples {
            let Some(bytes) = d.get(s.offset..s.offset.saturating_add(s.size)) else {
                return fail("MP4 采样超出文件范围");
            };
            hash.update(bytes);
        }
        let samples = &t.samples.samples;
        let pts_scale = presented_timescale(edits.as_deref(), t.samples.timescale, movie.timescale);
        out.push(TrackInfo {
            handler: t.samples.handler.clone(),
            timescale: t.samples.timescale,
            presented_timescale: pts_scale,
            media_pts: samples.iter().map(|s| s.presentation_time).collect(),
            presented_pts: samples
                .iter()
                .map(|s| {
                    present_in_scale(
                        s.presentation_time,
                        edits.as_deref(),
                        t.samples.timescale,
                        movie.timescale,
                        pts_scale,
                    )
                })
                .collect(),
            durations: samples.iter().map(|s| s.duration).collect(),
            sizes: samples.iter().map(|s| s.size).collect(),
            sha256: crate::hex(&hash.finalize()),
        });
    }
    Ok(out)
}

pub fn json(tracks: &[TrackInfo]) -> Value {
    Value::Array(
        tracks
            .iter()
            .map(|t| {
                json!({
                    "handler": t.handler,
                    "timescale": t.timescale,
                    "presented_timescale": t.presented_timescale,
                    "media_pts": t.media_pts,
                    "presented_pts": t.presented_pts,
                    "durations": t.durations,
                    "sizes": t.sizes,
                    "sha256": t.sha256,
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_mapping_matches_avfoundation_segments() {
        // No edits: identity.
        assert_eq!(present(7, None, 600, 600), Some(7));
        assert_eq!(presented_timescale(None, 600, 600), 600);
        // Empty edit of 740/600 s, then media from 0: shifted by 740 ticks.
        let edits = [(740, -1), (3000, 0)];
        assert_eq!(presented_timescale(Some(&edits), 600, 600), 600);
        assert_eq!(present(0, Some(&edits), 600, 600), Some(740));
        assert_eq!(present(2999, Some(&edits), 600, 600), Some(3739));
        assert_eq!(present(3000, Some(&edits), 600, 600), None);
        // B-frame shift: media 2048 maps to 0 (track 10240, movie 1000).
        let shift = [(3000, 2048)];
        assert_eq!(presented_timescale(Some(&shift), 10240, 1000), 10240);
        assert_eq!(present(2048, Some(&shift), 10240, 1000), Some(0));
        assert_eq!(present(1024, Some(&shift), 10240, 1000), None);
    }

    #[test]
    fn non_integer_tick_timed_metadata_keeps_exact_rational_time() {
        // Fractional cover time 0.400400 s = 12012/30000 s before a 600 Hz meta track.
        let edits = [(12012, -1), (50, 0)];
        let scale = presented_timescale(Some(&edits), 600, 30000);
        assert_eq!(scale, 15000);
        assert_eq!(
            present_in_scale(0, Some(&edits), 600, 30000, scale),
            Some(6006)
        );
        // 6006 / 15000 == 12012 / 30000 == 0.400400 s exactly.
        assert_eq!(6006i128 * 30000, 12012i128 * scale as i128);

        // Variable cover time 0.533333 s = 533333/1_000_000 s before a 600 Hz meta track.
        let var_edits = [(533_333, -1), (1667, 0)];
        let var_scale = presented_timescale(Some(&var_edits), 600, 1_000_000);
        assert_eq!(var_scale, 3_000_000);
        assert_eq!(
            present_in_scale(0, Some(&var_edits), 600, 1_000_000, var_scale),
            Some(1_599_999)
        );
        assert_eq!(1_599_999i128 * 1_000_000, 533_333i128 * var_scale as i128);
    }

    #[test]
    fn aac_priming_edit_list_maps_exact_samples() {
        // Standard 2112-sample AAC priming at 44100 Hz, movie timescale 600, 1.0 s duration.
        let priming = [(600, 2112)];
        let scale = presented_timescale(Some(&priming), 44100, 600);
        assert_eq!(scale, 44100);
        // Samples 0, 1024, 2048 fall before 2112 priming offset -> None.
        assert_eq!(present_in_scale(0, Some(&priming), 44100, 600, scale), None);
        assert_eq!(
            present_in_scale(1024, Some(&priming), 44100, 600, scale),
            None
        );
        assert_eq!(
            present_in_scale(2048, Some(&priming), 44100, 600, scale),
            None
        );
        // Sample 3072 -> 3072 - 2112 = 960 ticks in 44100 Hz.
        assert_eq!(
            present_in_scale(3072, Some(&priming), 44100, 600, scale),
            Some(960)
        );
        // Sample at 46080 (< 2112 + 44100 = 46212) -> 43968; next sample 47104 -> None.
        assert_eq!(
            present_in_scale(46080, Some(&priming), 44100, 600, scale),
            Some(43968)
        );
        assert_eq!(
            present_in_scale(47104, Some(&priming), 44100, 600, scale),
            None
        );

        // Leading non-integer empty edit (333/1000 s) + 2112-sample AAC priming.
        let shifted_priming = [(333, -1), (1000, 2112)];
        let shifted_scale = presented_timescale(Some(&shifted_priming), 44100, 1000);
        assert_eq!(shifted_scale, 441_000);
        assert_eq!(
            present_in_scale(2048, Some(&shifted_priming), 44100, 1000, shifted_scale),
            None
        );
        // 333/1000 + 960/44100 = (333*441 + 960*10) / 441_000 = 156453 / 441_000.
        assert_eq!(
            present_in_scale(3072, Some(&shifted_priming), 44100, 1000, shifted_scale),
            Some(156_453)
        );
    }
}
