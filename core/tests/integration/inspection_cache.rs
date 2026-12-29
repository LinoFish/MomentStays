//! Tests for the Rust incremental `InspectionCache` and its C ABI (`ms_inspection_cache_*`).

use momentstays_core::bench::google_motion_photo;
use momentstays_core::engine::batch::Progress;
use momentstays_core::engine::cabi::{
    ms_inspection_cache_clear, ms_inspection_cache_folder, ms_inspection_cache_free,
    ms_inspection_cache_new, ms_inspection_cache_remove_folder, ms_inspection_cache_rows,
    ms_inspection_cache_stats, ms_stop_cancel, ms_stop_free, ms_stop_new, MsInspectionCacheStats,
    MsNative, MS_ERROR, MS_OK,
};
use momentstays_core::engine::decisions::selection::Url;
use momentstays_core::engine::inspection_cache::InspectionCache;
use momentstays_core::engine::request::{Events, NoEvents};
use momentstays_core::engine::scanrow::ScanRow;
use momentstays_core::engine::{Native, StopToken};
use momentstays_core::ffi::{ms_core_bytes, ms_core_free};
use serde_json::{json, Value};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct DummyNative;
impl Native for DummyNative {
    fn image_decodes(&self, _data: &[u8]) -> Option<bool> {
        Some(true)
    }
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "ms-icache-test-{tag}-{}-{}",
            std::process::id(),
            momentstays_core::engine::uuid()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn url_of(path: &Path) -> Url {
    Url::new(path.to_string_lossy().into_owned(), path.is_dir())
}

fn static_jpeg() -> Vec<u8> {
    vec![0xFF, 0xD8, 0xFF, 0xD9]
}

#[derive(Default)]
struct CollectEvents {
    batches: Mutex<Vec<Vec<ScanRow>>>,
    progress: Mutex<Vec<(usize, usize)>>,
}

impl Events for CollectEvents {
    fn progress(&self, p: &Progress) {
        self.progress.lock().unwrap().push((p.index, p.total));
    }
    fn rows_ready(&self, rows: &[ScanRow]) {
        self.batches.lock().unwrap().push(rows.to_vec());
    }
}

#[test]
fn cache_hits_direction_isolation_and_neutral_parse_sharing() {
    let dir = TempDir::new("hits");
    let photo = dir.path().join("sample.jpg");
    std::fs::write(&photo, google_motion_photo(0, 0)).unwrap();

    let cache = InspectionCache::new();
    let token = StopToken::new();
    let src = [url_of(&photo)];

    // First scan in to-apple parses once and keeps its lightweight snapshot in memory (no `/tmp` snapshot files).
    let rows = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "to-apple", false)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].is_motion);
    assert!(!cache.folder().exists());
    let s1 = cache.stats();
    assert_eq!(s1.parse_count, 1);
    assert_eq!(s1.source_read_count, 1);
    assert_eq!(s1.projection_hit_count, 0);

    // Switching to android-to-android reuses the neutral snapshot without re-parsing.
    let transfer_rows = cache
        .rows(
            &DummyNative,
            &NoEvents,
            &token,
            &src,
            "android-to-android",
            false,
        )
        .unwrap();
    assert_eq!(transfer_rows.len(), 1);
    let s2 = cache.stats();
    assert_eq!(s2.parse_count, 1);
    assert_eq!(s2.transfer_validation_count, 1);

    // Switching to to-android runs pair validation (isolated from neutral parse).
    let pair_rows = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "to-android", false)
        .unwrap();
    assert_eq!(pair_rows.len(), 1);
    assert!(!pair_rows[0].is_motion);
    let s3 = cache.stats();
    assert_eq!(s3.parse_count, 1);
    assert_eq!(s3.pair_validation_count, 1);

    // Switching across all three directions hits cached projections with zero extra parses/validations.
    for d in ["to-apple", "to-android", "android-to-android"] {
        let hit = cache
            .rows(&DummyNative, &NoEvents, &token, &src, d, false)
            .unwrap();
        assert_eq!(hit.len(), 1);
    }
    let s4 = cache.stats();
    assert_eq!(s4.parse_count, 1);
    assert_eq!(s4.pair_validation_count, 1);
    assert_eq!(s4.transfer_validation_count, 1);
    assert_eq!(s4.projection_hit_count, 3);

    // Unknown direction is rejected cleanly without corrupting cache.
    let err = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "unknown-dir", false)
        .unwrap_err();
    assert!(err.0.contains("未知转换方向"));
}

#[test]
fn file_modification_and_sibling_movie_invalidation() {
    let dir = TempDir::new("invalidate");
    let photo = dir.path().join("live.jpg");
    let movie = dir.path().join("live.mov");
    let original = google_motion_photo(0, 0);
    std::fs::write(&photo, &original).unwrap();
    std::fs::write(&movie, b"mov-v1").unwrap();

    let cache = InspectionCache::new();
    let token = StopToken::new();
    let src = [url_of(&photo)];

    let first = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "to-apple", false)
        .unwrap();
    assert_eq!(cache.stats().parse_count, 1);

    // Modify photo bytes (size changes -> version changes) -> invalidates neutral inspection.
    let mut modified = original.clone();
    modified.push(0);
    std::fs::write(&photo, &modified).unwrap();
    let second = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "to-apple", false)
        .unwrap();
    assert_eq!(cache.stats().parse_count, 2);
    assert_ne!(first[0].version, second[0].version);

    // Run to-android pair validation, then mutate sibling .mov -> invalidates only pair validation.
    _ = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "to-android", false)
        .unwrap();
    let pairs_before = cache.stats().pair_validation_count;
    let parses_before = cache.stats().parse_count;

    // Unchanged sibling -> projection hit.
    _ = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "to-android", false)
        .unwrap();
    assert_eq!(cache.stats().pair_validation_count, pairs_before);

    // Modify sibling .mov -> pair validation re-runs, neutral parse stays untouched.
    std::fs::write(&movie, b"mov-v2-longer").unwrap();
    _ = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "to-android", false)
        .unwrap();
    assert_eq!(cache.stats().pair_validation_count, pairs_before + 1);
    assert_eq!(cache.stats().parse_count, parses_before);
}

#[test]
fn directory_inventory_reuse_additions_deletions_and_missing_sources() {
    let dir = TempDir::new("folder");
    let folder = dir.path().join("photos");
    std::fs::create_dir_all(&folder).unwrap();
    let one = folder.join("one.jpg");
    let two = folder.join("two.jpg");
    let sample = google_motion_photo(0, 0);
    std::fs::write(&one, &sample).unwrap();

    let cache = InspectionCache::new();
    let token = StopToken::new();
    let src = [url_of(&folder)];

    // Initial folder scan enumerates once and parses one file.
    let r1 = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "to-apple", false)
        .unwrap();
    assert_eq!(r1.len(), 1);
    assert_eq!(cache.stats().enumeration_count, 1);
    assert_eq!(cache.stats().parse_count, 1);

    // Unchanged folder reuses inventory without re-enumerating.
    let r2 = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "to-apple", false)
        .unwrap();
    assert_eq!(r2.len(), 1);
    assert_eq!(cache.stats().enumeration_count, 1);
    assert_eq!(cache.stats().parse_count, 1);
    assert_eq!(cache.stats().projection_hit_count, 1);

    // Add second file and remove first file -> only addition parsed, deletion evicted.
    std::fs::write(&two, &sample).unwrap();
    std::fs::remove_file(&one).unwrap();
    let r3 = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "to-apple", false)
        .unwrap();
    assert_eq!(r3.len(), 1);
    assert!(r3[0].source.ends_with("two.jpg"));
    assert_eq!(cache.stats().parse_count, 2);

    // Non-existent source is skipped cleanly (returns empty rows).
    let missing = dir.path().join("does-not-exist.jpg");
    let r4 = cache
        .rows(
            &DummyNative,
            &NoEvents,
            &token,
            &[url_of(&missing)],
            "to-apple",
            false,
        )
        .unwrap();
    assert!(r4.is_empty());
}

#[test]
fn in_memory_snapshot_reused_across_directions_and_cleared_cleanly() {
    let dir = TempDir::new("snapshot-memory");
    let photo = dir.path().join("p.jpg");
    std::fs::write(&photo, google_motion_photo(0, 0)).unwrap();

    let cache = InspectionCache::new();
    let token = StopToken::new();
    let src = [url_of(&photo)];

    _ = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "to-apple", false)
        .unwrap();
    assert_eq!(cache.stats().parse_count, 1);
    // No per-photo JSON snapshot files are created on disk.
    assert!(!cache.folder().exists());

    // Switching to android-to-android and honor-to-google reuses the in-memory snapshot without re-parsing.
    let rows = cache
        .rows(
            &DummyNative,
            &NoEvents,
            &token,
            &src,
            "android-to-android",
            false,
        )
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(cache.stats().parse_count, 1);

    // `remove_folder` remains a safe no-op and does not disturb in-memory snapshots.
    cache.remove_folder();
    let rows2 = cache
        .rows(
            &DummyNative,
            &NoEvents,
            &token,
            &src,
            "honor-to-google",
            false,
        )
        .unwrap();
    assert_eq!(rows2.len(), 1);
    assert_eq!(cache.stats().parse_count, 1);

    // Clear resets in-memory entries so the next scan re-parses.
    cache.clear();
    let rows3 = cache
        .rows(&DummyNative, &NoEvents, &token, &src, "to-apple", false)
        .unwrap();
    assert_eq!(rows3.len(), 1);
    assert_eq!(cache.stats().parse_count, 2);
}

#[test]
fn parallel_scan_deterministic_order_mixed_hits_expiry_and_mid_scan_cancel() {
    let dir = TempDir::new("parallel-determinism");
    let sample = google_motion_photo(0, 0);
    let count = 80usize;
    let mut urls = Vec::with_capacity(count);
    for i in 0..count {
        let p = dir.path().join(format!("photo_{i:03}.jpg"));
        std::fs::write(&p, &sample).unwrap();
        urls.push(url_of(&p));
    }

    let cache = InspectionCache::new();
    let events = CollectEvents::default();
    let rows = cache
        .rows(
            &DummyNative,
            &events,
            &StopToken::new(),
            &urls,
            "to-apple",
            false,
        )
        .unwrap();
    assert_eq!(rows.len(), count);
    // Returned rows and streamed batches must both preserve exact deterministic Finder order.
    let expected_relatives: Vec<String> = (0..count).map(|i| format!("photo_{i:03}.jpg")).collect();
    let returned_relatives: Vec<String> = rows.iter().map(|r| r.relative.clone()).collect();
    assert_eq!(returned_relatives, expected_relatives);
    let streamed_relatives: Vec<String> = events
        .batches
        .lock()
        .unwrap()
        .iter()
        .flatten()
        .map(|r| r.relative.clone())
        .collect();
    assert_eq!(streamed_relatives, expected_relatives);
    assert_eq!(cache.stats().parse_count, count as u64);

    // Mutate every 10th file -> mixed hit/miss parallel scan must re-parse only the 8 mutated files
    // and still return all 80 rows in exact deterministic order.
    let mut modified = sample.clone();
    modified.push(0);
    for i in (0..count).step_by(10) {
        std::fs::write(dir.path().join(format!("photo_{i:03}.jpg")), &modified).unwrap();
    }
    let rows2 = cache
        .rows(
            &DummyNative,
            &NoEvents,
            &StopToken::new(),
            &urls,
            "to-apple",
            false,
        )
        .unwrap();
    assert_eq!(rows2.len(), count);
    assert_eq!(
        rows2.iter().map(|r| r.relative.clone()).collect::<Vec<_>>(),
        expected_relatives
    );
    assert_eq!(cache.stats().parse_count, (count + 8) as u64);
    assert_eq!(cache.stats().projection_hit_count, (count - 8) as u64);

    // Mid-scan cancellation triggered from a progress/rows callback stops early without panic.
    struct CancelOnFirstBatch {
        token: Arc<StopToken>,
    }
    impl Events for CancelOnFirstBatch {
        fn rows_ready(&self, rows: &[ScanRow]) {
            if !rows.is_empty() {
                self.token.cancel();
            }
        }
    }
    cache.clear();
    let token = Arc::new(StopToken::new());
    let cancel_events = CancelOnFirstBatch {
        token: Arc::clone(&token),
    };
    let (partial, produced) = cache
        .scan_rows(
            &DummyNative,
            &cancel_events,
            &token,
            &urls,
            "to-apple",
            false,
        )
        .unwrap();
    assert_eq!(partial.len(), produced);
    assert!(produced <= count);
}

#[test]
fn cancelled_scan_preserves_existing_cache_entries() {
    let dir = TempDir::new("cancel");
    let a = dir.path().join("a.jpg");
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::write(&a, google_motion_photo(0, 0)).unwrap();

    let cache = InspectionCache::new();
    _ = cache
        .rows(
            &DummyNative,
            &NoEvents,
            &StopToken::new(),
            &[url_of(&a)],
            "to-apple",
            false,
        )
        .unwrap();
    assert_eq!(cache.stats().parse_count, 1);

    // Pre-cancelled scan on another folder must NOT evict `a`.
    let cancelled = StopToken::new();
    cancelled.cancel();
    let res = cache
        .rows(
            &DummyNative,
            &NoEvents,
            &cancelled,
            &[url_of(&empty)],
            "to-apple",
            false,
        )
        .unwrap();
    assert!(res.is_empty());

    // `a` is still cached -> zero new parses.
    let res2 = cache
        .rows(
            &DummyNative,
            &NoEvents,
            &StopToken::new(),
            &[url_of(&a)],
            "to-apple",
            false,
        )
        .unwrap();
    assert_eq!(res2.len(), 1);
    assert_eq!(cache.stats().parse_count, 1);
    assert_eq!(cache.stats().projection_hit_count, 1);
}

#[test]
fn large_batch_streaming_and_incremental_append() {
    let dir = TempDir::new("large-batch");
    let count = 135usize;
    let jpg = static_jpeg();
    let mut urls = Vec::with_capacity(count);
    for i in 0..count {
        let p = dir.path().join(format!("img_{i:04}.jpg"));
        std::fs::write(&p, &jpg).unwrap();
        urls.push(url_of(&p));
    }

    let cache = InspectionCache::new();
    let events = CollectEvents::default();
    let token = StopToken::new();

    // Stream-only mode delivers all 135 rows across >= 3 batches (64 + 64 + 7)
    // and returns empty Vec from rows().
    let (returned, total) = cache
        .scan_rows(&DummyNative, &events, &token, &urls, "to-apple", true)
        .unwrap();
    assert!(returned.is_empty());
    assert_eq!(total, count);

    let batches = events.batches.lock().unwrap();
    assert!(
        batches.len() >= 3,
        "expected >= 3 streamed batches, got {}",
        batches.len()
    );
    let streamed_count: usize = batches.iter().map(Vec::len).sum();
    assert_eq!(streamed_count, count);
    let prog = events.progress.lock().unwrap();
    assert_eq!(prog.last().copied(), Some((count, count)));
    assert_eq!(cache.stats().parse_count, count as u64);

    // Append 1 new file -> only 1 new parse, 135 projection hits.
    let extra = dir.path().join("img_9999.jpg");
    std::fs::write(&extra, &jpg).unwrap();
    urls.push(url_of(&extra));
    let (returned2, total2) = cache
        .scan_rows(&DummyNative, &NoEvents, &token, &urls, "to-apple", false)
        .unwrap();
    assert_eq!(returned2.len(), count + 1);
    assert_eq!(total2, count + 1);
    assert_eq!(cache.stats().parse_count, (count + 1) as u64);
    assert_eq!(cache.stats().projection_hit_count, count as u64);
}

#[test]
fn concurrent_access_is_safe_and_deadlock_free() {
    let dir = TempDir::new("concurrent");
    let sample = google_motion_photo(0, 0);
    let mut urls = Vec::new();
    for i in 0..16 {
        let p = dir.path().join(format!("c_{i:02}.jpg"));
        std::fs::write(&p, &sample).unwrap();
        urls.push(url_of(&p));
    }

    let cache = Arc::new(InspectionCache::new());
    let mut handles = Vec::new();
    for t in 0..4 {
        let cache = Arc::clone(&cache);
        let urls = urls.clone();
        handles.push(std::thread::spawn(move || {
            let dir_name = if t % 2 == 0 {
                "to-apple"
            } else {
                "android-to-android"
            };
            for _ in 0..3 {
                let rows = cache
                    .rows(
                        &DummyNative,
                        &NoEvents,
                        &StopToken::new(),
                        &urls,
                        dir_name,
                        false,
                    )
                    .unwrap();
                assert_eq!(rows.len(), 16);
                let _ = cache.stats();
            }
        }));
    }
    for h in handles {
        h.join().expect("worker thread panicked");
    }
    // `remove_folder` does not take the cache lock and succeeds safely.
    cache.remove_folder();
    assert!(!cache.folder().exists());
}

unsafe fn read_json_response(resp: *mut momentstays_core::ffi::Response) -> Value {
    assert!(!resp.is_null());
    let mut len = 0usize;
    let ptr = ms_core_bytes(resp, 0, &mut len);
    assert!(!ptr.is_null());
    let slice = std::slice::from_raw_parts(ptr, len);
    let val: Value = serde_json::from_slice(slice).expect("valid JSON response");
    ms_core_free(resp);
    val
}

#[test]
fn cabi_lifecycle_streaming_stats_and_error_guards() {
    let dir = TempDir::new("cabi");
    let photo = dir.path().join("cabi.jpg");
    std::fs::write(&photo, google_motion_photo(0, 0)).unwrap();

    unsafe {
        // Null-pointer safety checks.
        let mut stats = MsInspectionCacheStats::default();
        assert_eq!(
            ms_inspection_cache_stats(std::ptr::null(), &mut stats),
            MS_ERROR
        );
        let err_folder = read_json_response(ms_inspection_cache_folder(std::ptr::null()));
        assert!(err_folder["error"].is_string());
        let err_rows = read_json_response(ms_inspection_cache_rows(
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            std::ptr::null(),
        ));
        assert!(err_rows["error"].is_string());
        ms_inspection_cache_clear(std::ptr::null_mut());
        ms_inspection_cache_remove_folder(std::ptr::null());
        ms_inspection_cache_free(std::ptr::null_mut());

        // Create cache and query folder.
        let cache = ms_inspection_cache_new();
        assert!(!cache.is_null());
        let folder_val = read_json_response(ms_inspection_cache_folder(cache));
        let folder_path = PathBuf::from(folder_val["folder"].as_str().unwrap());

        // Streamed scan with C callbacks.
        struct Ctx {
            rows_seen: AtomicUsize,
            progress_seen: AtomicUsize,
        }
        extern "C" fn on_rows(ctx: *mut c_void, ptr: *const u8, len: usize) {
            let ctx = unsafe { &*(ctx as *const Ctx) };
            let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
            let arr: Value = serde_json::from_slice(slice).unwrap();
            ctx.rows_seen
                .fetch_add(arr.as_array().unwrap().len(), Ordering::SeqCst);
        }
        extern "C" fn on_progress(ctx: *mut c_void, ptr: *const u8, len: usize) {
            let ctx = unsafe { &*(ctx as *const Ctx) };
            let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
            let v: Value = serde_json::from_slice(slice).unwrap();
            assert!(v["total"].as_u64().is_some());
            ctx.progress_seen.fetch_add(1, Ordering::SeqCst);
        }
        let ctx = Ctx {
            rows_seen: AtomicUsize::new(0),
            progress_seen: AtomicUsize::new(0),
        };
        let host = MsNative {
            context: (&ctx as *const Ctx) as *mut c_void,
            progress: Some(on_progress),
            existing_output: None,
            rows_ready: Some(on_rows),
            prepare_output_times: None,
        };

        let req = json!({
            "sources": [photo.to_string_lossy()],
            "direction": "to-apple",
            "stream_only": true,
            "messages": true,
        })
        .to_string();
        let token = ms_stop_new();
        let reply = read_json_response(ms_inspection_cache_rows(
            cache,
            &host,
            req.as_ptr(),
            req.len(),
            token,
        ));
        assert!(reply.get("error").is_none(), "unexpected error: {reply}");
        assert_eq!(reply["count"], 1);
        assert!(reply.get("rows").is_none());
        assert_eq!(ctx.rows_seen.load(Ordering::SeqCst), 1);
        assert!(ctx.progress_seen.load(Ordering::SeqCst) >= 1);
        assert!(!folder_path.exists());

        // Check stats via C ABI.
        assert_eq!(ms_inspection_cache_stats(cache, &mut stats), MS_OK);
        assert_eq!(stats.parse_count, 1);
        assert_eq!(stats.source_read_count, 1);
        assert_eq!(stats.projection_hit_count, 0);

        // Second call hits cache.
        let reply2 = read_json_response(ms_inspection_cache_rows(
            cache,
            &host,
            req.as_ptr(),
            req.len(),
            token,
        ));
        assert_eq!(reply2["count"], 1);
        assert_eq!(ms_inspection_cache_stats(cache, &mut stats), MS_OK);
        assert_eq!(stats.parse_count, 1);
        assert_eq!(stats.projection_hit_count, 1);

        // Cancelled token returns 0 rows.
        ms_stop_cancel(token);
        let reply3 = read_json_response(ms_inspection_cache_rows(
            cache,
            &host,
            req.as_ptr(),
            req.len(),
            token,
        ));
        assert_eq!(reply3["count"], 0);
        ms_stop_free(token);

        // Clear removes temporary snapshot folder.
        ms_inspection_cache_clear(cache);
        assert!(!folder_path.exists());

        // Invalid request buffer returns error JSON.
        let bad = read_json_response(ms_inspection_cache_rows(
            cache,
            std::ptr::null(),
            std::ptr::null(),
            10,
            std::ptr::null(),
        ));
        assert!(bad["error"].is_string());

        ms_inspection_cache_free(cache);
    }
}

/// Build a valid Google Motion Photo whose embedded MP4 has two `vide` tracks
/// (primary + auxiliary HD cover track), matching `candidates::prepare`.
fn two_track_google_motion_photo() -> Vec<u8> {
    let bx = |kind: &[u8; 4], body: &[u8]| -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    };
    let full = |kind: &[u8; 4], body: &[u8]| -> Vec<u8> {
        let mut v = vec![0u8; 4];
        v.extend_from_slice(body);
        bx(kind, &v)
    };
    let ftyp = bx(b"ftyp", b"isom\0\0\x02\0isommp41");
    let mdat_offset = (ftyp.len() + 8) as u32;
    let mdat = bx(b"mdat", &[0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21]);

    // mvhd (v0): creation(4), mod(4), timescale(4)=1000, duration(4)=1000, rest(80)
    let mut mvhd_body = vec![0u8; 96];
    mvhd_body[8..12].copy_from_slice(&1000u32.to_be_bytes());
    mvhd_body[12..16].copy_from_slice(&1000u32.to_be_bytes());
    mvhd_body[92..96].copy_from_slice(&3u32.to_be_bytes());
    let mvhd = full(b"mvhd", &mvhd_body);

    let make_vide_trak = |track_id: u32| -> Vec<u8> {
        let mut tkhd_body = vec![0u8; 80];
        tkhd_body[8..12].copy_from_slice(&track_id.to_be_bytes());
        tkhd_body[16..20].copy_from_slice(&1000u32.to_be_bytes());
        let tkhd = full(b"tkhd", &tkhd_body);

        let mut mdhd_body = vec![0u8; 20];
        mdhd_body[8..12].copy_from_slice(&1000u32.to_be_bytes());
        mdhd_body[12..16].copy_from_slice(&1000u32.to_be_bytes());
        let mdhd = full(b"mdhd", &mdhd_body);

        let mut hdlr_body = vec![0u8; 21];
        hdlr_body[4..8].copy_from_slice(b"vide");
        let hdlr = full(b"hdlr", &hdlr_body);

        let mut stsd_body = 1u32.to_be_bytes().to_vec();
        stsd_body.extend_from_slice(&bx(b"avc1", &[0u8; 78]));
        let stsd = full(b"stsd", &stsd_body);

        let mut stts_body = 1u32.to_be_bytes().to_vec();
        stts_body.extend_from_slice(&1u32.to_be_bytes());
        stts_body.extend_from_slice(&1000u32.to_be_bytes());
        let stts = full(b"stts", &stts_body);

        let mut stsc_body = 1u32.to_be_bytes().to_vec();
        for v in [1u32, 1, 1] {
            stsc_body.extend_from_slice(&v.to_be_bytes());
        }
        let stsc = full(b"stsc", &stsc_body);

        let mut stsz_body = 0u32.to_be_bytes().to_vec();
        stsz_body.extend_from_slice(&1u32.to_be_bytes());
        stsz_body.extend_from_slice(&8u32.to_be_bytes());
        let stsz = full(b"stsz", &stsz_body);

        let mut stco_body = 1u32.to_be_bytes().to_vec();
        stco_body.extend_from_slice(&mdat_offset.to_be_bytes());
        let stco = full(b"stco", &stco_body);

        let stbl = bx(b"stbl", &[stsd, stts, stsc, stsz, stco].concat());
        let minf = bx(b"minf", &stbl);
        let mdia = bx(b"mdia", &[mdhd, hdlr, minf].concat());
        bx(b"trak", &[tkhd, mdia].concat())
    };

    let moov = bx(
        b"moov",
        &[mvhd, make_vide_trak(1), make_vide_trak(2)].concat(),
    );
    let new_video = [ftyp, mdat, moov].concat();

    let xmp = format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description xmlns:GCamera=\"http://ns.google.com/photos/1.0/camera/\" xmlns:Container=\"http://ns.google.com/photos/1.0/container/\" xmlns:Item=\"http://ns.google.com/photos/1.0/container/item/\" GCamera:MotionPhoto=\"1\" GCamera:MotionPhotoPresentationTimestampUs=\"0\"><Container:Directory><rdf:Seq><rdf:li><Container:Item Item:Semantic=\"Primary\" Item:Length=\"0\"/></rdf:li><rdf:li><Container:Item Item:Semantic=\"MotionPhoto\" Item:Length=\"{}\"/></rdf:li></rdf:Seq></Container:Directory></rdf:Description></rdf:RDF></x:xmpmeta>",
        new_video.len()
    );
    let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    payload.extend_from_slice(xmp.as_bytes());
    let mut out = vec![0xFF, 0xD8];
    out.extend_from_slice(&momentstays_core::jpeg::app(0xE1, &payload).unwrap());
    out.extend_from_slice(&momentstays_core::jpeg::app(0xDB, &[0; 65]).unwrap());
    out.extend_from_slice(
        &momentstays_core::jpeg::app(0xC0, b"\x08\x10\0\x10\0\x01\x01\x11\0").unwrap(),
    );
    out.extend_from_slice(&momentstays_core::jpeg::app(0xDA, b"\x01\x01\0\0\0\0").unwrap());
    out.extend_from_slice(&[0xFF, 0xD9]);
    out.extend_from_slice(&new_video);
    out
}

#[test]
fn scan_rows_expose_cover_candidate_capability_and_refresh_on_source_change() {
    let dir = TempDir::new("cover-cap");
    let single = dir.path().join("single.jpg");
    let dual = dir.path().join("dual.jpg");
    let plain = dir.path().join("plain.jpg");
    let one_track = google_motion_photo(0, 0);
    let two_track = two_track_google_motion_photo();
    std::fs::write(&single, &one_track).unwrap();
    std::fs::write(&dual, &two_track).unwrap();
    std::fs::write(&plain, static_jpeg()).unwrap();

    let cache = InspectionCache::new();
    let token = StopToken::new();
    let rows = cache
        .rows(
            &DummyNative,
            &NoEvents,
            &token,
            &[url_of(&dual), url_of(&plain), url_of(&single)],
            "to-apple",
            false,
        )
        .unwrap();
    assert_eq!(rows.len(), 3);
    let by_name: std::collections::HashMap<_, _> = rows
        .iter()
        .map(|r| (r.relative.as_str(), r.has_cover_candidates))
        .collect();
    assert_eq!(by_name["dual.jpg"], Some(true));
    assert_eq!(by_name["single.jpg"], Some(false));
    assert_eq!(by_name["plain.jpg"], Some(false));

    // Warm cache hit preserves `has_cover_candidates` without re-parsing.
    let parses = cache.stats().parse_count;
    let warm = cache
        .rows(
            &DummyNative,
            &NoEvents,
            &token,
            &[url_of(&dual)],
            "to-apple",
            false,
        )
        .unwrap();
    assert_eq!(warm[0].has_cover_candidates, Some(true));
    assert_eq!(cache.stats().parse_count, parses);

    // Source modification from 2-track to 1-track invalidates cache and updates capability to false.
    std::fs::write(&dual, &one_track).unwrap();
    let updated = cache
        .rows(
            &DummyNative,
            &NoEvents,
            &token,
            &[url_of(&dual)],
            "to-apple",
            false,
        )
        .unwrap();
    assert_eq!(updated[0].has_cover_candidates, Some(false));
    assert_eq!(cache.stats().parse_count, parses + 1);
}
