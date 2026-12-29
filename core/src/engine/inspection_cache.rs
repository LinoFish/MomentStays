//! Stateful incremental source-inspection cache (replaces Swift `SourceInspectionCache`).
//!
//! Keeps, per normalized source path:
//! * the `lstat` file version (`SourceVersion`) inspected,
//! * one direction-independent neutral parse result (compact in-memory
//!   `Snapshot` struct, or the stored parse error),
//! * one cached `ScanRow` projection per conversion direction,
//! * sibling movie stamps for Apple Live Photo pair invalidation (`to-android`),
//! * cached directory inventories, directory listings, and Live Photo movie selections.
//!
//! All decision rules come directly from [`crate::engine::decisions::inspection_cache`].
//! A single scan runs entirely in Rust with zero per-file FFI round-trips,
//! executing cache misses concurrently via [`crate::engine::batch::perform`]
//! and streaming completed rows in deterministic order via [`Events::rows_ready`].

use crate::engine::batch::{self, Progress};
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
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

/// Compact in-memory snapshot of a successful neutral parse.
#[derive(Clone, Debug)]
struct Snapshot {
    video_start: usize,
    video_end: usize,
    #[allow(dead_code)]
    timestamp: Option<i64>,
    #[allow(dead_code)]
    timestamp_tag: Option<String>,
    #[allow(dead_code)]
    ultra: bool,
    #[allow(dead_code)]
    cover_frame: Option<i64>,
    #[allow(dead_code)]
    format: String,
}

impl Snapshot {
    fn valid_for_len(&self, source_len: usize) -> bool {
        self.video_start <= self.video_end && self.video_end <= source_len
    }
}

struct Entry {
    version: SourceVersion,
    snapshot: Option<Snapshot>,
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
            snapshot: None,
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
        self.entries.remove(key);
    }
}

enum SlotState {
    Pending,
    Missing,
    Ready(Box<ScanRow>),
}

enum WorkKind {
    Limited,
    PairValidation,
    Read {
        neutral_use: NeutralUse,
        row_from: RowFrom,
        existing_snapshot: Option<Snapshot>,
        existing_to_apple: Option<ScanRow>,
    },
    CachedFinish {
        row: ScanRow,
    },
}

struct WorkItem {
    index: usize,
    key: String,
    path: PathBuf,
    relative: String,
    version: SourceVersion,
    kind: WorkKind,
    time_checked: bool,
    capture_time_missing: Option<bool>,
    hdr_checked: bool,
    private_hdr_supported: Option<bool>,
    private_hdr_reason: Option<String>,
}

struct NeutralUpdate {
    snapshot: Option<Snapshot>,
    parse_error: Option<String>,
    to_apple_row: ScanRow,
}

struct WorkUpdate {
    index: usize,
    key: String,
    version: SourceVersion,
    row: ScanRow,
    neutral_update: Option<NeutralUpdate>,
    time_checked: bool,
    capture_time_missing: Option<bool>,
    hdr_checked: bool,
    private_hdr_supported: Option<bool>,
    private_hdr_reason: Option<String>,
}

enum WorkOutcome {
    Ok(Box<WorkUpdate>),
    Changed { key: String, err: Error },
    Err(Error),
    Skipped,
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

        // Phase 1: Lightweight enumeration & eviction under brief lock.
        let (base, selected) = {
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
            (base, selected)
        };

        let base_norm = fs.normalized(&base);
        let base_prefix = if base_norm.path.ends_with('/') {
            base_norm.path.clone()
        } else {
            format!("{}/", base_norm.path)
        };

        // Stat & compute relative paths lock-free (`selected` entries are already normalized).
        let total = selected.len();
        let mut prepared: Vec<(String, Option<SourceVersion>)> = Vec::with_capacity(total);
        for file_url in &selected {
            if token.is_cancelled() {
                return Ok((Vec::new(), 0));
            }
            let relative =
                relative_under_normalized(fs, &file_url.path, &base_norm.path, &base_prefix)?;
            let current = SourceVersion::read(Path::new(&file_url.path));
            prepared.push((relative, current));
        }

        // Phase 2: Short lock lookup to classify hits vs misses.
        let mut slots: Vec<SlotState> = (0..total).map(|_| SlotState::Pending).collect();
        let mut jobs: Vec<WorkItem> = Vec::new();
        let mut pair_snapshots: HashMap<PathBuf, Arc<Vec<Stamp>>> = HashMap::new();
        let mut initial_completed = 0usize;

        {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            for (index, (file_url, (relative, current))) in
                selected.iter().zip(prepared).enumerate()
            {
                if token.is_cancelled() {
                    break;
                }
                let file_path = Path::new(&file_url.path);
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
                    slots[index] = SlotState::Missing;
                    initial_completed += 1;
                    continue;
                };

                if plan.replace || !state.entries.contains_key(&file_url.path) {
                    state.evict(&file_url.path);
                    state
                        .entries
                        .insert(file_url.path.clone(), Entry::new(version));
                }

                if plan.action == EntryAction::Limited {
                    jobs.push(WorkItem {
                        index,
                        key: file_url.path.clone(),
                        path: file_path.to_path_buf(),
                        relative,
                        version,
                        kind: WorkKind::Limited,
                        time_checked: true,
                        capture_time_missing: None,
                        hdr_checked: true,
                        private_hdr_supported: None,
                        private_hdr_reason: None,
                    });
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
                    pair_changed =
                        !recorded.is_some_and(|previous| Arc::ptr_eq(previous, versions));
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

                match proj.source {
                    Source::Cached => {
                        self.stats
                            .projection_hit_count
                            .fetch_add(1, Ordering::Relaxed);
                        let cached = entry
                            .projections
                            .get(direction)
                            .ok_or_else(|| Error::new("检查缓存状态无效，请重新扫描"))?;
                        let mut row = rebase(cached, &relative, version);
                        let is_honor_private =
                            HdrKind::from_label(&row.hdr) == HdrKind::HonorPrivate;
                        let fin = rules::finish(FinishFacts {
                            time_checked: entry.time_checked,
                            honor_private_hdr: is_honor_private,
                            hdr_checked: entry.hdr_checked,
                        });
                        if !fin.check_time && !fin.preflight_hdr {
                            row.private_hdr_supported = entry.private_hdr_supported;
                            row.private_hdr_reason = entry.private_hdr_reason.clone();
                            row.capture_time_missing = entry.capture_time_missing;
                            entry.projections.insert(direction.to_string(), row.clone());
                            slots[index] = SlotState::Ready(Box::new(row));
                            initial_completed += 1;
                        } else {
                            jobs.push(WorkItem {
                                index,
                                key: file_url.path.clone(),
                                path: file_path.to_path_buf(),
                                relative,
                                version,
                                kind: WorkKind::CachedFinish { row },
                                time_checked: entry.time_checked,
                                capture_time_missing: entry.capture_time_missing,
                                hdr_checked: entry.hdr_checked,
                                private_hdr_supported: entry.private_hdr_supported,
                                private_hdr_reason: entry.private_hdr_reason.clone(),
                            });
                        }
                    }
                    Source::PairValidation => {
                        jobs.push(WorkItem {
                            index,
                            key: file_url.path.clone(),
                            path: file_path.to_path_buf(),
                            relative,
                            version,
                            kind: WorkKind::PairValidation,
                            time_checked: entry.time_checked,
                            capture_time_missing: entry.capture_time_missing,
                            hdr_checked: entry.hdr_checked,
                            private_hdr_supported: entry.private_hdr_supported,
                            private_hdr_reason: entry.private_hdr_reason.clone(),
                        });
                    }
                    Source::Read => {
                        jobs.push(WorkItem {
                            index,
                            key: file_url.path.clone(),
                            path: file_path.to_path_buf(),
                            relative,
                            version,
                            kind: WorkKind::Read {
                                neutral_use: proj.neutral.unwrap_or(NeutralUse::Parse),
                                row_from: proj.row,
                                existing_snapshot: entry.snapshot.clone(),
                                existing_to_apple: entry.projections.get("to-apple").cloned(),
                            },
                            time_checked: entry.time_checked,
                            capture_time_missing: entry.capture_time_missing,
                            hdr_checked: entry.hdr_checked,
                            private_hdr_supported: entry.private_hdr_supported,
                            private_hdr_reason: entry.private_hdr_reason.clone(),
                        });
                    }
                }
            }
        }

        // Phase 3: Lock-free concurrent execution of misses via `batch::perform`,
        // streaming rows in deterministic selection order.
        let mut produced = 0usize;
        let mut result = if stream_only {
            Vec::new()
        } else {
            Vec::with_capacity(total)
        };
        let mut pending = PendingFlush::new(events);
        let mut last_progress = Instant::now() - PROGRESS_INTERVAL;
        let mut next_emit = 0usize;
        let mut completed = initial_completed;

        let advance_ready = |slots: &mut [SlotState],
                             next_emit: &mut usize,
                             produced: &mut usize,
                             result: &mut Vec<ScanRow>,
                             pending: &mut PendingFlush<'_>| {
            while *next_emit < slots.len() {
                match &slots[*next_emit] {
                    SlotState::Pending => break,
                    SlotState::Missing => {
                        *next_emit += 1;
                    }
                    SlotState::Ready(row) => {
                        if !stream_only {
                            result.push((**row).clone());
                        }
                        *produced += 1;
                        pending.push((**row).clone());
                        *next_emit += 1;
                    }
                }
            }
        };

        advance_ready(
            &mut slots,
            &mut next_emit,
            &mut produced,
            &mut result,
            &mut pending,
        );
        if completed > 0 {
            emit_progress(events, completed, total, &mut last_progress);
        }

        let mut updates: Vec<WorkUpdate> = Vec::with_capacity(jobs.len());
        let mut changed_keys: Vec<String> = Vec::new();
        let mut first_error: Option<Error> = None;

        if !jobs.is_empty() && !token.is_cancelled() {
            let pair_index = pairing::PairIndex::default();
            let abort_error = AtomicBool::new(false);
            let job_paths: Vec<PathBuf> = jobs.iter().map(|j| j.path.clone()).collect();
            batch::perform(
                &job_paths,
                batch::worker_limit(true),
                false,
                token,
                |job_idx| {
                    if token.is_cancelled() || abort_error.load(Ordering::Relaxed) {
                        return WorkOutcome::Skipped;
                    }
                    self.execute_work_item(native, direction, &jobs[job_idx], &pair_index, token)
                },
                |_job_idx, outcome| match outcome {
                    WorkOutcome::Skipped => {}
                    WorkOutcome::Changed { key, err } => {
                        abort_error.store(true, Ordering::Relaxed);
                        changed_keys.push(key);
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                    }
                    WorkOutcome::Err(err) => {
                        abort_error.store(true, Ordering::Relaxed);
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                    }
                    WorkOutcome::Ok(update) => {
                        let update = *update;
                        if !token.is_cancelled() && first_error.is_none() {
                            slots[update.index] = SlotState::Ready(Box::new(update.row.clone()));
                            advance_ready(
                                &mut slots,
                                &mut next_emit,
                                &mut produced,
                                &mut result,
                                &mut pending,
                            );
                            completed += 1;
                            emit_progress(events, completed, total, &mut last_progress);
                        }
                        updates.push(update);
                    }
                },
            );
        }

        pending.flush();

        // Phase 4: Batch write-back to `self.state` under a single lock acquisition.
        {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            for key in changed_keys {
                state.evict(&key);
            }
            for update in updates {
                if let Some(entry) = state.entries.get_mut(&update.key) {
                    if entry.version == update.version {
                        if let Some(neutral) = update.neutral_update {
                            entry.snapshot = neutral.snapshot;
                            entry.parse_error = neutral.parse_error;
                            entry.neutral_ready = true;
                            entry
                                .projections
                                .insert("to-apple".to_string(), neutral.to_apple_row);
                        }
                        if update.time_checked {
                            entry.time_checked = true;
                            entry.capture_time_missing = update.capture_time_missing;
                        }
                        if update.hdr_checked {
                            entry.hdr_checked = true;
                            entry.private_hdr_supported = update.private_hdr_supported;
                            entry.private_hdr_reason = update.private_hdr_reason;
                        }
                        entry.projections.insert(direction.to_string(), update.row);
                    }
                }
            }
            if token.is_cancelled() {
                state.pair_snapshots.extend(pair_snapshots);
            } else if direction == "to-android" {
                state.pair_snapshots = pair_snapshots;
            }
        }

        if let Some(err) = first_error {
            return Err(err);
        }
        Ok((result, produced))
    }

    fn execute_work_item(
        &self,
        native: &dyn Native,
        direction: &str,
        job: &WorkItem,
        pair_index: &pairing::PairIndex,
        token: &StopToken,
    ) -> WorkOutcome {
        let file_path = job.path.as_path();
        if matches!(job.kind, WorkKind::Limited) {
            let limited = rebase(
                &scanrow::scan_file(native, file_path, &job.relative, None),
                &job.relative,
                job.version,
            );
            return WorkOutcome::Ok(Box::new(WorkUpdate {
                index: job.index,
                key: job.key.clone(),
                version: job.version,
                row: limited,
                neutral_update: None,
                time_checked: false,
                capture_time_missing: None,
                hdr_checked: false,
                private_hdr_supported: None,
                private_hdr_reason: None,
            }));
        }

        let mut mapped_bytes = None;
        let mut neutral_update: Option<NeutralUpdate> = None;

        let mut row = match &job.kind {
            WorkKind::Limited => unreachable!(),
            WorkKind::CachedFinish { row } => row.clone(),
            WorkKind::PairValidation => {
                self.stats
                    .pair_validation_count
                    .fetch_add(1, Ordering::Relaxed);
                rebase(
                    &pairing::scan_indexed(native, file_path, &job.relative, pair_index, token),
                    &job.relative,
                    job.version,
                )
            }
            WorkKind::Read {
                neutral_use,
                row_from,
                existing_snapshot,
                existing_to_apple,
            } => {
                self.stats.source_read_count.fetch_add(1, Ordering::Relaxed);
                let bytes = match read_mapped(file_path) {
                    Ok(b) => b,
                    Err(err) => return WorkOutcome::Err(err),
                };

                let need_parse = match neutral_use {
                    NeutralUse::StoredError => false,
                    NeutralUse::SnapshotElseParse => !existing_snapshot
                        .as_ref()
                        .is_some_and(|s| s.valid_for_len(bytes.len())),
                    NeutralUse::Parse => true,
                };

                let neutral_to_apple = if need_parse {
                    self.stats.parse_count.fetch_add(1, Ordering::Relaxed);
                    let parsed = format::parse(&bytes);
                    if SourceVersion::read(file_path) != Some(job.version) {
                        return WorkOutcome::Changed {
                            key: job.key.clone(),
                            err: Error::new("检查期间来源发生变化，请重试"),
                        };
                    }
                    // Reuse `parsed` inside `scanrow::scan_file_with_parsed` to avoid a second `format::parse`.
                    let neutral_row = scanrow::scan_file_with_parsed(
                        native,
                        file_path,
                        &job.relative,
                        Some(&bytes),
                        Some(&parsed),
                    );
                    let (snapshot, parse_error) = match parsed {
                        Ok(photo) => (
                            Some(Snapshot {
                                video_start: photo.video.start,
                                video_end: photo.video.end,
                                timestamp: photo.timestamp,
                                timestamp_tag: photo.timestamp_tag,
                                ultra: photo.ultra,
                                cover_frame: photo.cover_frame,
                                format: photo.format,
                            }),
                            None,
                        ),
                        Err(err) => (None, Some(err.0)),
                    };
                    let row_for_neutral = neutral_row.clone();
                    neutral_update = Some(NeutralUpdate {
                        snapshot,
                        parse_error,
                        to_apple_row: neutral_row,
                    });
                    Some(row_for_neutral)
                } else {
                    existing_to_apple.clone()
                };

                let built = if *row_from == RowFrom::NeutralRow {
                    let Some(neutral_row) = neutral_to_apple.as_ref() else {
                        return WorkOutcome::Err(Error::new("检查缓存状态无效，请重新扫描"));
                    };
                    rebase(neutral_row, &job.relative, job.version)
                } else {
                    self.stats
                        .transfer_validation_count
                        .fetch_add(1, Ordering::Relaxed);
                    let raw = match direction {
                        "android-to-android" => {
                            transfer::scan_file(native, file_path, &job.relative, Some(&bytes))
                        }
                        "honor-to-google" => honor_to_google::scan_file_with_bytes(
                            native,
                            file_path,
                            &job.relative,
                            Some(&bytes),
                        ),
                        _ => scanrow::scan_file(native, file_path, &job.relative, Some(&bytes)),
                    };
                    rebase(&raw, &job.relative, job.version)
                };
                mapped_bytes = Some(bytes);
                built
            }
        };

        let is_honor_private = HdrKind::from_label(&row.hdr) == HdrKind::HonorPrivate;
        let fin = rules::finish(FinishFacts {
            time_checked: job.time_checked,
            honor_private_hdr: is_honor_private,
            hdr_checked: job.hdr_checked,
        });

        let mut time_checked = job.time_checked;
        let mut capture_time_missing = job.capture_time_missing;
        if fin.check_time {
            capture_time_missing =
                photo_time_io::capture_time_missing_with_bytes(file_path, mapped_bytes.as_deref());
            time_checked = true;
        }

        let mut hdr_checked = job.hdr_checked;
        let mut private_hdr_supported = job.private_hdr_supported;
        let mut private_hdr_reason = job.private_hdr_reason.clone();
        if fin.preflight_hdr {
            let preflight_bytes = |b: &[u8]| {
                crate::honor_ehdr::preflight(b).or_else(|e| hdr::honor::preflight(b).map_err(|_| e))
            };
            let preflight_res = match mapped_bytes.as_deref() {
                Some(b) => Some(preflight_bytes(b)),
                None => read_mapped(file_path).ok().map(|b| preflight_bytes(&b)),
            };
            match preflight_res {
                Some(Ok(())) => {
                    private_hdr_supported = Some(true);
                    private_hdr_reason = None;
                }
                Some(Err(e)) => {
                    private_hdr_supported = Some(false);
                    private_hdr_reason = Some(e.0);
                }
                None => {
                    private_hdr_supported = Some(false);
                    private_hdr_reason = Some("无法验证荣耀私有 HDR 标定配置".into());
                }
            }
            hdr_checked = true;
        }

        row.private_hdr_supported = private_hdr_supported;
        row.private_hdr_reason = private_hdr_reason.clone();
        row.capture_time_missing = capture_time_missing;

        drop(mapped_bytes);

        if SourceVersion::read(file_path) != Some(job.version) {
            return WorkOutcome::Changed {
                key: job.key.clone(),
                err: Error::new("检查期间来源发生变化，请重试"),
            };
        }
        if token.is_cancelled() {
            return WorkOutcome::Skipped;
        }

        WorkOutcome::Ok(Box::new(WorkUpdate {
            index: job.index,
            key: job.key.clone(),
            version: job.version,
            row,
            neutral_update,
            time_checked,
            capture_time_missing,
            hdr_checked,
            private_hdr_supported,
            private_hdr_reason,
        }))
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
                let selected =
                    vec![fs.normalized(&Url::new(image.to_string_lossy().into_owned(), false))];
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
        selection::selection_from_normalized_files(fs, &images)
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

fn relative_under_normalized(
    fs: &dyn Fs,
    norm_path: &str,
    root_path: &str,
    root_prefix: &str,
) -> Result<String> {
    if selection::has_prefix(fs, norm_path, root_prefix) {
        Ok(norm_path[root_prefix.len()..].to_string())
    } else {
        let path = norm_path;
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
        has_cover_candidates: row.has_cover_candidates,
    }
}
