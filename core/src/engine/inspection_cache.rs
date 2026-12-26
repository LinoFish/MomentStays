//! Stateful incremental source-inspection cache (replaces Swift `SourceInspectionCache`).
//!
//! Keeps, per normalized source path:
//! * the `lstat` file version (`SourceVersion`) inspected,
//! * one direction-independent neutral parse result (compact private temporary
//!   JSON snapshot on disk, or the stored parse error),
//! * one cached `ScanRow` projection per conversion direction,
//! * sibling movie stamps for Apple Live Photo pair invalidation (`to-android`),
//! * cached directory inventories, directory listings, and Live Photo movie selections.
//!
//! All decision rules come directly from [`crate::engine::decisions::inspection_cache`].
//! A single scan runs entirely in Rust with zero per-file FFI round-trips,
//! streaming completed rows in batches via [`Events::rows_ready`].

use crate::engine::batch::Progress;
use crate::engine::burst;
use crate::engine::decisions::hdr_kind::HdrKind;
use crate::engine::decisions::inspection_cache::{
    self as rules, EntryAction, EntryFacts, FinishFacts, Neutral, NeutralUse, ProjectionFacts,
    RowFrom, Source, MOVIE_EXTENSIONS, STILL_EXTENSIONS,
};
use crate::engine::decisions::selection::{self, Fs, Url};
use crate::engine::decisions::settings::DIRECTIONS;
use crate::engine::live::{honor_to_google, pairing, transfer};
use crate::engine::request::Events;
use crate::engine::scanrow::{self, ScanRow, SourceVersion};
use crate::engine::{failure, hdr, paths, photo_time_io, read_mapped, uuid, Native, StopToken};
use crate::{format, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SNAPSHOT_SCHEMA: u32 = 1;
const BATCH_FLUSH_COUNT: usize = 64;
const BATCH_FLUSH_INTERVAL: Duration = Duration::from_millis(50);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

/// Telemetry counters matching Swift `SourceInspectionCache`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub enumeration_count: u64,
    pub parse_count: u64,
    pub pair_validation_count: u64,
    pub transfer_validation_count: u64,
    pub source_read_count: u64,
    pub projection_hit_count: u64,
}

#[derive(Default)]
struct AtomicStats {
    enumeration_count: AtomicU64,
    parse_count: AtomicU64,
    pair_validation_count: AtomicU64,
    transfer_validation_count: AtomicU64,
    source_read_count: AtomicU64,
    projection_hit_count: AtomicU64,
}

impl AtomicStats {
    fn snapshot(&self) -> Stats {
        Stats {
            enumeration_count: self.enumeration_count.load(Ordering::Relaxed),
            parse_count: self.parse_count.load(Ordering::Relaxed),
            pair_validation_count: self.pair_validation_count.load(Ordering::Relaxed),
            transfer_validation_count: self.transfer_validation_count.load(Ordering::Relaxed),
            source_read_count: self.source_read_count.load(Ordering::Relaxed),
            projection_hit_count: self.projection_hit_count.load(Ordering::Relaxed),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    path: String,
    version: Option<SourceVersion>,
}

/// Compact private temporary snapshot of a successful neutral parse.
///
/// Stored on disk (never retained in RAM for large folders). Unreadable,
/// deleted, or incompatible snapshots are smoothly ignored and re-parsed.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Snapshot {
    schema: u32,
    video_start: usize,
    video_end: usize,
    timestamp: Option<i64>,
    timestamp_tag: Option<String>,
    ultra: bool,
    cover_frame: Option<i64>,
    format: String,
}

struct Entry {
    version: SourceVersion,
    payload: Option<PathBuf>,
    parse_error: Option<String>,
    neutral_ready: bool,
    time_checked: bool,
    capture_time_missing: Option<bool>,
    private_hdr_supported: Option<bool>,
    private_hdr_reason: Option<String>,
    hdr_checked: bool,
    projections: HashMap<String, ScanRow>,
    pair_versions: Option<Arc<Vec<Stamp>>>,
}

impl Entry {
    fn new(version: SourceVersion) -> Self {
        Self {
            version,
            payload: None,
            parse_error: None,
            neutral_ready: false,
            time_checked: false,
            capture_time_missing: None,
            private_hdr_supported: None,
            private_hdr_reason: None,
            hdr_checked: false,
            projections: HashMap::new(),
            pair_versions: None,
        }
    }

    fn neutral(&self) -> Neutral {
        if !self.neutral_ready {
            Neutral::None
        } else if self.parse_error.is_some() {
            Neutral::Error
        } else {
            Neutral::Snapshot
        }
    }
}

struct Inventory {
    directories: Vec<Stamp>,
    files: Vec<Url>,
}

struct DirectoryListing {
    version: SourceVersion,
    files: Vec<PathBuf>,
}

struct MovieSelection {
    versions: Arc<Vec<Stamp>>,
    images: Vec<Url>,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<String, Entry>,
    inventories: HashMap<String, Inventory>,
    directory_listings: HashMap<String, DirectoryListing>,
    pair_snapshots: HashMap<PathBuf, Arc<Vec<Stamp>>>,
    movie_selections: HashMap<String, MovieSelection>,
    movie_snapshots: HashMap<PathBuf, Arc<Vec<Stamp>>>,
}

impl CacheState {
    fn evict(&mut self, key: &str) {
        if let Some(entry) = self.entries.remove(key) {
            if let Some(payload) = entry.payload {
                let _ = std::fs::remove_file(payload);
            }
        }
    }
}

/// Thread-safe incremental source-inspection cache.
///
/// `folder` is immutable so [`Self::remove_folder`] can run from any thread
/// (e.g. synchronous app-termination cleanup) without blocking on an active scan.
pub struct InspectionCache {
    folder: PathBuf,
    stats: AtomicStats,
    state: Mutex<CacheState>,
}

impl Default for InspectionCache {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for InspectionCache {
    fn drop(&mut self) {
        self.remove_folder();
    }
}

impl InspectionCache {
    /// Create a cache with a private temporary snapshot directory.
    pub fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("MomentStays-inspections-{}", uuid()));
        Self::with_folder(folder)
    }

    /// Create a cache using the given private temporary snapshot directory.
    pub fn with_folder(folder: PathBuf) -> Self {
        Self {
            folder,
            stats: AtomicStats::default(),
            state: Mutex::new(CacheState::default()),
        }
    }

    /// Immutable path of the private temporary snapshot folder.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Lock-free snapshot of telemetry counters.
    pub fn stats(&self) -> Stats {
        self.stats.snapshot()
    }

    /// Best-effort removal of the private temporary snapshot folder.
    /// Touches only the immutable folder path, so it is safe from any thread
    /// even while a scan is active.
    pub fn remove_folder(&self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }

    /// Clear all in-memory cache state and delete the private snapshot folder.
    pub fn clear(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.entries.clear();
        state.inventories.clear();
        state.directory_listings.clear();
        state.pair_snapshots.clear();
        state.movie_selections.clear();
        state.movie_snapshots.clear();
        let _ = std::fs::remove_dir_all(&self.folder);
    }

    /// Incrementally inspect `sources` for `direction`, reusing unchanged folder
    /// inventories, neutral parses, and per-direction projections.
    ///
    /// When `stream_only` is true, rows are delivered exclusively via
    /// [`Events::rows_ready`] and the returned `Vec` is empty (avoiding duplicate
    /// serialization across the C ABI).
    pub fn rows(
        &self,
        native: &dyn Native,
        events: &dyn Events,
        token: &StopToken,
        sources: &[Url],
        direction: &str,
        stream_only: bool,
    ) -> Result<Vec<ScanRow>> {
        self.rows_with_fs(
            selection::system(),
            native,
            events,
            token,
            sources,
            direction,
            stream_only,
        )
    }

    /// Run an incremental scan and return both the collected rows (empty when
    /// `stream_only` is true) and the total number of rows produced.
    pub fn scan_rows(
        &self,
        native: &dyn Native,
        events: &dyn Events,
        token: &StopToken,
        sources: &[Url],
        direction: &str,
        stream_only: bool,
    ) -> Result<(Vec<ScanRow>, usize)> {
        self.scan_rows_with_fs(
            selection::system(),
            native,
            events,
            token,
            sources,
            direction,
            stream_only,
        )
    }

    /// Like [`Self::rows`], using a custom [`Fs`] implementation.
    #[allow(clippy::too_many_arguments)]
    pub fn rows_with_fs(
        &self,
        fs: &dyn Fs,
        native: &dyn Native,
        events: &dyn Events,
        token: &StopToken,
        sources: &[Url],
        direction: &str,
        stream_only: bool,
    ) -> Result<Vec<ScanRow>> {
        self.scan_rows_with_fs(fs, native, events, token, sources, direction, stream_only)
            .map(|(rows, _)| rows)
    }

    /// Like [`Self::scan_rows`], using a custom [`Fs`] implementation.
    #[allow(clippy::too_many_arguments)]
    pub fn scan_rows_with_fs(
        &self,
        fs: &dyn Fs,
        native: &dyn Native,
        events: &dyn Events,
        token: &StopToken,
        sources: &[Url],
        direction: &str,
        stream_only: bool,
    ) -> Result<(Vec<ScanRow>, usize)> {
        if !DIRECTIONS.contains(&direction) {
            return failure("未知转换方向");
        }
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let (base, selected) = self.selection(fs, &mut state, sources, token)?;
        // A cancelled inventory is incomplete and must never evict valid entries.
        let cancelled = token.is_cancelled();
        if rules::evict_unselected(cancelled) {
            let active: HashSet<&str> = selected.iter().map(|u| u.path.as_str()).collect();
            let stale: Vec<String> = state
                .entries
                .keys()
                .filter(|k| !active.contains(k.as_str()))
                .cloned()
                .collect();
            for key in stale {
                state.evict(&key);
            }
        }
        if cancelled {
            return Ok((Vec::new(), 0));
        }

        let base_norm = fs.normalized(&base);
        let base_prefix = if base_norm.path.ends_with('/') {
            base_norm.path.clone()
        } else {
            format!("{}/", base_norm.path)
        };

        let total = selected.len();
        let mut produced = 0usize;
        let mut result = if stream_only {
            Vec::new()
        } else {
            Vec::with_capacity(total)
        };
        let mut pending = PendingFlush::new(events);
        let mut last_progress = Instant::now() - PROGRESS_INTERVAL;

        let pair_index = pairing::PairIndex::default();
        let mut pair_snapshots = HashMap::new();
        for (index, file_url) in selected.iter().enumerate() {
            if token.is_cancelled() {
                break;
            }
            let relative = relative_under(fs, file_url, &base_norm.path, &base_prefix)?;
            let file_path = Path::new(&file_url.path);
            let current = SourceVersion::read(file_path);
            let entry_matches = current.is_some()
                && state
                    .entries
                    .get(&file_url.path)
                    .is_some_and(|e| Some(e.version) == current);
            let over_limit = current.is_some_and(|v| v.size > burst::MAX_IMAGE);
            let burst_candidate = current.is_some()
                && over_limit
                && burst::filename_candidate(&paths::file_name(file_path));

            let plan = rules::entry(
                direction,
                EntryFacts {
                    version_present: current.is_some(),
                    entry_matches,
                    over_limit,
                    burst_candidate,
                },
            );
            let (Some(version), true) = (current, plan.action != EntryAction::Missing) else {
                state.evict(&file_url.path);
                emit_progress(events, index + 1, total, &mut last_progress);
                continue;
            };

            if plan.replace || !state.entries.contains_key(&file_url.path) {
                state.evict(&file_url.path);
                state
                    .entries
                    .insert(file_url.path.clone(), Entry::new(version));
            }

            if plan.action == EntryAction::Limited {
                let limited = rebase(
                    &scanrow::scan_file(native, file_path, &relative, None),
                    &relative,
                    version,
                );
                if let Some(entry) = state.entries.get_mut(&file_url.path) {
                    entry
                        .projections
                        .insert(direction.to_string(), limited.clone());
                }
                if !stream_only {
                    result.push(limited.clone());
                }
                produced += 1;
                pending.push(limited);
                emit_progress(events, index + 1, total, &mut last_progress);
                continue;
            }

            let mut pair_versions: Option<Arc<Vec<Stamp>>> = None;
            let mut pair_changed = false;
            if plan.check_pair {
                let directory = file_path.parent().unwrap_or(Path::new("."));
                if !pair_snapshots.contains_key(directory) {
                    let stamps = siblings(fs, &mut state, file_path, false)?;
                    let snapshot = state
                        .pair_snapshots
                        .get(directory)
                        .filter(|previous| previous.as_ref() == &stamps)
                        .cloned()
                        .unwrap_or_else(|| Arc::new(stamps));
                    pair_snapshots.insert(directory.to_path_buf(), snapshot);
                }
                let versions = &pair_snapshots[directory];
                let recorded = state
                    .entries
                    .get(&file_url.path)
                    .and_then(|e| e.pair_versions.as_ref());
                pair_changed = !recorded.is_some_and(|previous| Arc::ptr_eq(previous, versions));
                pair_versions = Some(versions.clone());
            }

            let proj_facts = {
                let entry = state
                    .entries
                    .get(&file_url.path)
                    .ok_or_else(|| Error::new("检查缓存状态无效，请重新扫描"))?;
                ProjectionFacts {
                    pair_changed,
                    cached: entry.projections.contains_key(direction),
                    neutral: entry.neutral(),
                }
            };
            if !rules::reachable(direction, plan.check_pair, proj_facts) {
                return failure("检查缓存状态无效，请重新扫描");
            }
            let proj = rules::projection(direction, plan.check_pair, proj_facts);

            let entry = state
                .entries
                .get_mut(&file_url.path)
                .ok_or_else(|| Error::new("检查缓存状态无效，请重新扫描"))?;
            if proj.reset_pair {
                entry.projections.remove("to-android");
                entry.pair_versions = pair_versions;
            }

            // Keep mapped bytes alive when `Source::Read` ran so `preflight_hdr`
            // can inspect the same mapping without re-reading the file.
            let mut mapped_bytes = None;
            let mut row = match proj.source {
                Source::Cached => {
                    self.stats
                        .projection_hit_count
                        .fetch_add(1, Ordering::Relaxed);
                    let cached = entry
                        .projections
                        .get(direction)
                        .ok_or_else(|| Error::new("检查缓存状态无效，请重新扫描"))?;
                    rebase(cached, &relative, version)
                }
                Source::PairValidation => {
                    self.stats
                        .pair_validation_count
                        .fetch_add(1, Ordering::Relaxed);
                    rebase(
                        &pairing::scan_indexed(native, file_path, &relative, &pair_index, token),
                        &relative,
                        version,
                    )
                }
                Source::Read => {
                    self.stats.source_read_count.fetch_add(1, Ordering::Relaxed);
                    let bytes = read_mapped(file_path)?;
                    self.run_neutral(
                        native,
                        file_path,
                        &relative,
                        entry,
                        &bytes,
                        proj.neutral.unwrap_or(NeutralUse::Parse),
                    )?;
                    let built = if proj.row == RowFrom::NeutralRow {
                        let neutral_row = entry
                            .projections
                            .get("to-apple")
                            .ok_or_else(|| Error::new("检查缓存状态无效，请重新扫描"))?;
                        rebase(neutral_row, &relative, version)
                    } else {
                        self.stats
                            .transfer_validation_count
                            .fetch_add(1, Ordering::Relaxed);
                        let raw = match direction {
                            "android-to-android" => {
                                transfer::scan_file(native, file_path, &relative, Some(&bytes))
                            }
                            "honor-to-google" => honor_to_google::scan_file_with_bytes(
                                native,
                                file_path,
                                &relative,
                                Some(&bytes),
                            ),
                            _ => scanrow::scan_file(native, file_path, &relative, Some(&bytes)),
                        };
                        rebase(&raw, &relative, version)
                    };
                    mapped_bytes = Some(bytes);
                    built
                }
            };

            let is_honor_private = HdrKind::from_label(&row.hdr) == HdrKind::HonorPrivate;
            let fin = rules::finish(FinishFacts {
                time_checked: entry.time_checked,
                honor_private_hdr: is_honor_private,
                hdr_checked: entry.hdr_checked,
            });
            if fin.check_time {
                entry.capture_time_missing = photo_time_io::capture_time_missing(file_path);
                entry.time_checked = true;
            }
            if fin.preflight_hdr {
                let preflight_bytes = |b: &[u8]| {
                    crate::honor_ehdr::preflight(b)
                        .or_else(|e| hdr::honor::preflight(b).map_err(|_| e))
                };
                let preflight_res = match mapped_bytes.as_deref() {
                    Some(b) => Some(preflight_bytes(b)),
                    None => read_mapped(file_path).ok().map(|b| preflight_bytes(&b)),
                };
                match preflight_res {
                    Some(Ok(())) => {
                        entry.private_hdr_supported = Some(true);
                        entry.private_hdr_reason = None;
                    }
                    Some(Err(e)) => {
                        entry.private_hdr_supported = Some(false);
                        entry.private_hdr_reason = Some(e.0);
                    }
                    None => {
                        entry.private_hdr_supported = Some(false);
                        entry.private_hdr_reason = Some("无法验证荣耀私有 HDR 标定配置".into());
                    }
                }
                entry.hdr_checked = true;
            }

            row.private_hdr_supported = entry.private_hdr_supported;
            row.private_hdr_reason = entry.private_hdr_reason.clone();
            row.capture_time_missing = entry.capture_time_missing;

            drop(mapped_bytes);

            if SourceVersion::read(file_path) != Some(version) {
                state.evict(&file_url.path);
                return failure("检查期间来源发生变化，请重试");
            }
            if token.is_cancelled() {
                break;
            }
            if let Some(entry) = state.entries.get_mut(&file_url.path) {
                entry.projections.insert(direction.to_string(), row.clone());
            }
            if !stream_only {
                result.push(row.clone());
            }
            produced += 1;
            pending.push(row);
            emit_progress(events, index + 1, total, &mut last_progress);
        }

        pending.flush();
        if token.is_cancelled() {
            state.pair_snapshots.extend(pair_snapshots);
        } else if direction == "to-android" {
            state.pair_snapshots = pair_snapshots;
        }
        Ok((result, produced))
    }

    fn run_neutral(
        &self,
        native: &dyn Native,
        file: &Path,
        relative: &str,
        entry: &mut Entry,
        bytes: &[u8],
        use_plan: NeutralUse,
    ) -> Result<()> {
        match use_plan {
            NeutralUse::StoredError => return Ok(()),
            NeutralUse::SnapshotElseParse => {
                if let Some(ref payload) = entry.payload {
                    if read_snapshot(payload, bytes.len()).is_some() {
                        return Ok(());
                    }
                }
                // Externally removed or corrupt snapshot: fall through and re-parse.
                entry.neutral_ready = false;
            }
            NeutralUse::Parse => {}
        }

        self.stats.parse_count.fetch_add(1, Ordering::Relaxed);
        let parsed = format::parse(bytes);
        if SourceVersion::read(file) != Some(entry.version) {
            return failure("检查期间来源发生变化，请重试");
        }
        let neutral_row = scanrow::scan_file(native, file, relative, Some(bytes));
        entry
            .projections
            .insert("to-apple".to_string(), neutral_row);

        match parsed {
            Ok(photo) => {
                let snapshot = Snapshot {
                    schema: SNAPSHOT_SCHEMA,
                    video_start: photo.video.start,
                    video_end: photo.video.end,
                    timestamp: photo.timestamp,
                    timestamp_tag: photo.timestamp_tag,
                    ultra: photo.ultra,
                    cover_frame: photo.cover_frame,
                    format: photo.format,
                };
                if let Some(old) = entry.payload.take() {
                    let _ = std::fs::remove_file(old);
                }
                let path = write_snapshot(&self.folder, &snapshot)?;
                entry.payload = Some(path);
                entry.parse_error = None;
            }
            Err(err) => {
                if let Some(old) = entry.payload.take() {
                    let _ = std::fs::remove_file(old);
                }
                entry.parse_error = Some(err.0);
            }
        }
        entry.neutral_ready = true;
        Ok(())
    }

    fn source_files(
        &self,
        fs: &dyn Fs,
        state: &mut CacheState,
        source: &Url,
        token: &StopToken,
    ) -> Result<Vec<Url>> {
        let Some(root_version) = SourceVersion::read_directory(Path::new(&source.path)) else {
            return selection::files(fs, source);
        };
        if let Some(prev) = state.inventories.get(&source.path) {
            if unchanged_directories(&prev.directories) {
                return Ok(prev.files.clone());
            }
        }
        self.stats.enumeration_count.fetch_add(1, Ordering::Relaxed);
        let Some(walk) = fs.walk_cancellable(source, token) else {
            return failure("无法读取照片文件夹");
        };
        if token.is_cancelled() {
            return Ok(Vec::new());
        }
        let mut directories = vec![Stamp {
            path: source.path.clone(),
            version: Some(root_version),
        }];
        let mut files = Vec::new();
        for item in walk.entries {
            if token.is_cancelled() {
                return Ok(Vec::new());
            }
            let entry = item.map_err(Error::new)?;
            if entry.is_symlink {
                continue;
            }
            if entry.is_dir {
                let ver = SourceVersion::read_directory(Path::new(&entry.path));
                directories.push(Stamp {
                    path: entry.path.clone(),
                    version: ver,
                });
            }
            if entry.is_regular && matches_ext(&STILL_EXTENSIONS, &entry.path) {
                files.push(fs.normalized(&Url::new(entry.path, false)));
            }
        }
        if let Some(err) = walk.errors.first() {
            return failure(err.clone());
        }
        if !unchanged_directories(&directories) {
            return failure("读取期间文件夹发生变化，请重试");
        }
        state.inventories.insert(
            source.path.clone(),
            Inventory {
                directories,
                files: files.clone(),
            },
        );
        Ok(files)
    }

    fn selection(
        &self,
        fs: &dyn Fs,
        state: &mut CacheState,
        sources: &[Url],
        token: &StopToken,
    ) -> Result<(Url, Vec<Url>)> {
        let mut images = Vec::new();
        let mut stills = pairing::StillIndex::default();
        let mut movie_snapshots = HashMap::new();
        for source in sources.iter().map(|s| fs.normalized(s)) {
            if token.is_cancelled() {
                break;
            }
            if !Path::new(&source.path).exists() {
                continue;
            }
            if matches_ext(&MOVIE_EXTENSIONS, &source.path) {
                let path = Path::new(&source.path);
                let directory = path.parent().unwrap_or(Path::new("."));
                if !movie_snapshots.contains_key(directory) {
                    let stamps = siblings(fs, state, path, true)?;
                    let snapshot = state
                        .movie_snapshots
                        .get(directory)
                        .filter(|previous| previous.as_ref() == &stamps)
                        .cloned()
                        .unwrap_or_else(|| Arc::new(stamps));
                    movie_snapshots.insert(directory.to_path_buf(), snapshot);
                }
                let versions = &movie_snapshots[directory];
                if let Some(prev) = state.movie_selections.get(&source.path) {
                    if Arc::ptr_eq(&prev.versions, versions) {
                        images.extend(prev.images.iter().cloned());
                        continue;
                    }
                }
                let image = match stills.matched_still(Path::new(&source.path), token) {
                    Ok(image) => image,
                    Err(_) if token.is_cancelled() => break,
                    Err(error) => return Err(error),
                };
                let selected = vec![Url::new(image.to_string_lossy().into_owned(), false)];
                state.movie_selections.insert(
                    source.path.clone(),
                    MovieSelection {
                        versions: versions.clone(),
                        images: selected.clone(),
                    },
                );
                images.extend(selected);
            } else {
                images.extend(self.source_files(fs, state, &source, token)?);
            }
        }
        if token.is_cancelled() {
            state.movie_snapshots.extend(movie_snapshots);
        } else {
            state.movie_snapshots = movie_snapshots;
        }
        if images.is_empty() {
            let base = sources
                .first()
                .map(|s| selection::root(fs, s))
                .unwrap_or_else(|| Url::new(self.folder.to_string_lossy().into_owned(), true));
            return Ok((base, Vec::new()));
        }
        selection::selection(fs, &images)
    }
}

struct PendingFlush<'a> {
    events: &'a dyn Events,
    rows: Vec<ScanRow>,
    last_flush: Instant,
}

impl<'a> PendingFlush<'a> {
    fn new(events: &'a dyn Events) -> Self {
        Self {
            events,
            rows: Vec::with_capacity(BATCH_FLUSH_COUNT),
            last_flush: Instant::now(),
        }
    }

    fn push(&mut self, row: ScanRow) {
        self.rows.push(row);
        if self.rows.len() >= BATCH_FLUSH_COUNT || self.last_flush.elapsed() >= BATCH_FLUSH_INTERVAL
        {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if !self.rows.is_empty() {
            self.events.rows_ready(&self.rows);
            self.rows.clear();
            self.last_flush = Instant::now();
        }
    }
}

impl Drop for PendingFlush<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

fn emit_progress(events: &dyn Events, index: usize, total: usize, last: &mut Instant) {
    if index == total || last.elapsed() >= PROGRESS_INTERVAL {
        *last = Instant::now();
        events.progress(&Progress {
            index,
            total,
            relative: String::new(),
            status: "scanned".into(),
            detail: String::new(),
        });
    }
}

fn matches_ext(exts: &[&str], path: &str) -> bool {
    let ext: String = selection::path_extension(path)
        .chars()
        .flat_map(char::to_lowercase)
        .collect();
    exts.contains(&ext.as_str())
}

fn unchanged_directories(recorded: &[Stamp]) -> bool {
    for stamp in recorded {
        if stamp.version.is_none() {
            return false;
        }
        if SourceVersion::read_directory(Path::new(&stamp.path)) != stamp.version {
            return false;
        }
    }
    true
}

fn directory_files<'a>(state: &'a mut CacheState, dir: &Path) -> Result<&'a [PathBuf]> {
    let Some(version) = SourceVersion::read_directory(dir) else {
        return failure("来源文件夹已删除或不可读取");
    };
    let key = dir.to_string_lossy().into_owned();
    let hit = state
        .directory_listings
        .get(&key)
        .is_some_and(|prev| prev.version == version);
    if !hit {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir).map_err(|e| crate::engine::io_error(dir, e))? {
            let entry = entry.map_err(|e| crate::engine::io_error(dir, e))?;
            files.push(entry.path());
        }
        state
            .directory_listings
            .insert(key.clone(), DirectoryListing { version, files });
    }
    Ok(&state.directory_listings[&key].files)
}

fn siblings(fs: &dyn Fs, state: &mut CacheState, file: &Path, images: bool) -> Result<Vec<Stamp>> {
    let parent = file.parent().unwrap_or_else(|| Path::new("/"));
    let listing = directory_files(state, parent)?;
    let mut matched: Vec<String> = listing
        .iter()
        .filter_map(|p| {
            let s = p.to_string_lossy().into_owned();
            let ok = if images {
                matches_ext(&STILL_EXTENSIONS, &s) || matches_ext(&MOVIE_EXTENSIONS, &s)
            } else {
                matches_ext(&MOVIE_EXTENSIONS, &s)
            };
            ok.then_some(s)
        })
        .collect();
    matched.sort();
    Ok(matched
        .into_iter()
        .map(|s| {
            let ver = SourceVersion::read(Path::new(&s));
            let norm = fs.normalized(&Url::new(s, false)).path;
            Stamp {
                path: norm,
                version: ver,
            }
        })
        .collect())
}

fn relative_under(fs: &dyn Fs, source: &Url, root_path: &str, root_prefix: &str) -> Result<String> {
    let norm = fs.normalized(source);
    if selection::has_prefix(fs, &norm.path, root_prefix) {
        Ok(norm.path[root_prefix.len()..].to_string())
    } else {
        let path = &norm.path;
        let root = root_path;
        failure(format!("输入文件位于所选目录之外：{path} / {root}"))
    }
}

fn rebase(row: &ScanRow, relative: &str, version: SourceVersion) -> ScanRow {
    ScanRow {
        source: row.source.clone(),
        relative: relative.to_string(),
        is_motion: row.is_motion,
        hdr: row.hdr.clone(),
        cover: row.cover.clone(),
        detail: row.detail.clone(),
        manufacturer: row.manufacturer.clone(),
        manufacturer_detail: row.manufacturer_detail.clone(),
        confirmed_static: row.confirmed_static,
        version: Some(version),
        burst: row.burst.clone(),
        capture_time_missing: row.capture_time_missing,
        private_hdr_supported: row.private_hdr_supported,
        private_hdr_reason: row.private_hdr_reason.clone(),
    }
}

fn ensure_private_folder(folder: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if !folder.exists() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(folder)
                .map_err(|e| crate::engine::io_error(folder, e))?;
            let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
        }
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(folder).map_err(|e| crate::engine::io_error(folder, e))?;
    }
    Ok(())
}

fn write_snapshot(folder: &Path, snapshot: &Snapshot) -> Result<PathBuf> {
    ensure_private_folder(folder)?;
    let id = uuid();
    let final_path = folder.join(format!("{id}.json"));
    let tmp_path = folder.join(format!(".{id}.tmp"));
    let bytes =
        serde_json::to_vec(snapshot).map_err(|e| Error::new(format!("JSON 编码失败：{e}")))?;
    std::fs::write(&tmp_path, &bytes).map_err(|e| crate::engine::io_error(&tmp_path, e))?;
    std::fs::rename(&tmp_path, &final_path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        crate::engine::io_error(&final_path, e)
    })?;
    Ok(final_path)
}

fn read_snapshot(path: &Path, source_len: usize) -> Option<Snapshot> {
    let data = std::fs::read(path).ok()?;
    let snap: Snapshot = serde_json::from_slice(&data).ok()?;
    if snap.schema != SNAPSHOT_SCHEMA
        || snap.video_start > snap.video_end
        || snap.video_end > source_len
    {
        return None;
    }
    Some(snap)
}
