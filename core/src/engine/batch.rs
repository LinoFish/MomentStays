//! Batch queue, bounded scheduling, cancellation, scan delivery and output decisions.
//! Single-item workflows and output integrity have independent owners.
use crate::engine::live::{pairing as android, to_android, transfer};
use crate::engine::options::ConversionOptions;
use crate::engine::output::ItemStatus;
use crate::engine::paths::{self, json as s};
use crate::engine::scanrow::{self, ScanRow, SourceVersion};
use crate::engine::{decisions::scheduling, folder_export};
use crate::engine::{failure, io_error, uuid, write_json, Native, StopToken, Timings};
use crate::Result;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::Instant;

// Compatibility exports: one implementation, existing CLI/host/test paths retained.
pub use crate::engine::live::to_apple::convert;
pub use crate::engine::output::{
    candidate_video_role, expected_names, is_candidate_photo_role, output_names, publish,
    rename_dir, restore_names, verify, Stage, WorkDir, REVISION,
};

/// Worker count of this host (`decisions::scheduling::worker_limit` with
/// `Host::current()`): 4 for scanning or pass-through converting (2 for heavy
/// conversions via [`scheduling::worker_limit_for`]), at most half the CPUs
/// and one per 2 GiB of memory. Apple hosts pass their own facts, thermal
/// state included (request `host`).
pub fn worker_limit(scanning: bool) -> usize {
    scheduling::worker_limit(scanning, &scheduling::Host::current())
}

/// Whether `options` explicitly request heavy pixel/HDR encode-decode or
/// video-frame decoding (cover candidates, chosen covers, legacy/private HDR
/// conversion, or forced JPEG re-encoding) rather than pass-through remux.
pub fn is_heavy_options(options: &ConversionOptions) -> bool {
    options.cover_index.is_some()
        || !options.cover_selections.is_empty()
        || options.output_mode == "livephoto+candidates"
        || options.legacy_hdr
        || options.honor_ehdr
        || (options.direction == "to-android" && !options.android.preserve_jpeg)
}

/// Whether the planned batch requires heavy pixel/HDR or video-frame codecs
/// (including HEIC → JPEG transcoding under `to-android`).
fn is_heavy_batch(options: &ConversionOptions, entries: &[PathBuf], active: &[usize]) -> bool {
    is_heavy_options(options)
        || (options.direction == "to-android"
            && options.android.container != "heic"
            && active.iter().any(|&i| {
                entries[i]
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| {
                        e.eq_ignore_ascii_case("heic") || e.eq_ignore_ascii_case("heif")
                    })
            }))
}

/// Fixed workers with weighted admission under this host's memory budget
/// (`decisions::scheduling`: physical memory / 8, at least 256 MiB; 1 GiB
/// when unknown): a large input waits until enough budget is free (and runs
/// alone if needed). `receive` is serialized.
/// Returns (peak workers in flight, peak reserved bytes).
pub fn perform<T: Send>(
    files: &[PathBuf],
    limit: usize,
    heavy: bool,
    token: &StopToken,
    work: impl Fn(usize) -> T + Sync,
    receive: impl FnMut(usize, T) + Send,
) -> (usize, u64) {
    if files.is_empty() {
        return (0, 0);
    }
    let budget = crate::platform::memory_budget();
    let costs: Vec<u64> = files
        .iter()
        .map(|f| scheduling::item_cost(std::fs::metadata(f).ok().map(|m| m.len()), budget, heavy))
        .collect();
    perform_costs(&costs, budget, limit, token, work, receive)
}

/// [`perform`] over reservations already decided (`costs`, under `budget`).
pub fn perform_costs<T: Send>(
    costs: &[u64],
    budget: u64,
    limit: usize,
    token: &StopToken,
    work: impl Fn(usize) -> T + Sync,
    receive: impl FnMut(usize, T) + Send,
) -> (usize, u64) {
    if costs.is_empty() {
        return (0, 0);
    }
    struct State {
        next: usize,
        used: u64,
        running: usize,
        peak: usize,
        peak_bytes: u64,
    }
    let state = Mutex::new(State {
        next: 0,
        used: 0,
        running: 0,
        peak: 0,
        peak_bytes: 0,
    });
    let changed = Condvar::new();
    // Releases an admitted item's budget even when `work` or `receive`
    // panics: otherwise the leaked reservation keeps every other worker
    // waiting for budget forever and the scope never joins (the panic is
    // re-raised by the scope and reported once all workers finish).
    struct Admitted<'a> {
        state: &'a Mutex<State>,
        changed: &'a Condvar,
        cost: u64,
    }
    impl Drop for Admitted<'_> {
        fn drop(&mut self) {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.used -= self.cost;
            st.running -= 1;
            self.changed.notify_all();
        }
    }
    let receive = Mutex::new(receive);
    let workers = scheduling::workers(limit, costs.len());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let (index, cost) = {
                    let mut st = state.lock().unwrap_or_else(|p| p.into_inner());
                    while st.next < costs.len()
                        && !token.is_cancelled()
                        && !scheduling::admits(st.used, costs[st.next], budget)
                    {
                        st = changed
                            .wait_timeout(st, std::time::Duration::from_millis(100))
                            .unwrap_or_else(|p| p.into_inner())
                            .0;
                    }
                    if st.next >= costs.len() || token.is_cancelled() {
                        return;
                    }
                    let index = st.next;
                    st.next += 1;
                    st.used += costs[index];
                    st.running += 1;
                    st.peak = st.peak.max(st.running);
                    st.peak_bytes = st.peak_bytes.max(st.used);
                    (index, costs[index])
                };
                let _admitted = Admitted {
                    state: &state,
                    changed: &changed,
                    cost,
                };
                let value = work(index);
                (receive.lock().unwrap_or_else(|p| p.into_inner()))(index, value);
            });
        }
    });
    let st = state.into_inner().unwrap_or_else(|p| p.into_inner());
    (st.peak, st.peak_bytes)
}

// ---------------------------------------------------------------------------
// Scan and run
// ---------------------------------------------------------------------------

/// Swift `NativeBatch.scan(sources:direction:…)`.
pub fn scan(
    native: &dyn Native,
    sources: &[PathBuf],
    direction: &str,
    token: &StopToken,
    concurrency: Option<usize>,
    mut rows_ready: impl FnMut(&[ScanRow]) + Send,
    mut progress: impl FnMut(usize, usize) + Send,
) -> Result<Vec<ScanRow>> {
    let (base, entries) = if direction == "to-android" {
        android::selection(sources)?
    } else {
        paths::selection(sources)?
    };
    let relatives: Vec<String> = entries
        .iter()
        .map(|e| paths::relative(e, &base))
        .collect::<Result<_>>()?;
    let mut rows: BTreeMap<usize, ScanRow> = BTreeMap::new();
    let mut pending: Vec<ScanRow> = Vec::new();
    let mut last = Instant::now() - std::time::Duration::from_secs(1);
    let total = entries.len();
    let mut completed = 0;
    let pair_index = android::PairIndex::default();
    perform(
        &entries,
        concurrency.unwrap_or_else(|| worker_limit(true)),
        false,
        token,
        |i| match direction {
            "to-android" => {
                android::scan_indexed(native, &entries[i], &relatives[i], &pair_index, token)
            }
            "honor-to-google" => {
                super::live::honor_to_google::scan_file(native, &entries[i], &relatives[i])
            }
            "android-to-android" => transfer::scan_file(native, &entries[i], &relatives[i], None),
            _ => scanrow::scan_file(native, &entries[i], &relatives[i], None),
        },
        |i, row| {
            completed += 1;
            pending.push(row.clone());
            rows.insert(i, row);
            if completed == total || last.elapsed().as_secs_f64() >= 0.1 {
                rows_ready(&pending);
                pending.clear();
                last = Instant::now();
            }
            progress(completed, total);
        },
    );
    if !pending.is_empty() {
        rows_ready(&pending);
    }
    Ok(rows.into_values().collect())
}

/// What to do with an output folder that already exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExistingOutput {
    Resume,
    Skip,
    Overwrite,
    Cancel,
}

impl ExistingOutput {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "resume" => Some(Self::Resume),
            "skip" => Some(Self::Skip),
            "overwrite" => Some(Self::Overwrite),
            "cancel" => Some(Self::Cancel),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Resume => "resume",
            Self::Skip => "skip",
            Self::Overwrite => "overwrite",
            Self::Cancel => "cancel",
        }
    }
}

/// Swift `BatchProgress`.
#[derive(Clone, Debug)]
pub struct Progress {
    pub index: usize,
    pub total: usize,
    pub relative: String,
    pub status: String,
    pub detail: String,
}

/// Swift `BatchOutcome`.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub counts: BTreeMap<String, usize>,
    pub report: Option<PathBuf>,
    pub report_data: Value,
    pub cancelled: bool,
}

impl Outcome {
    pub fn into_json(self, include_report_data: bool) -> Value {
        let mut reply = json!({
            "counts": self.counts,
            "report": self.report.as_ref().map(|path| path.to_string_lossy()),
            "cancelled": self.cancelled,
        });
        if include_report_data || self.report.is_none() {
            reply["report_data"] = self.report_data;
        }
        reply
    }
}

pub struct RunRequest<'a> {
    pub sources: &'a [PathBuf],
    pub output: &'a Path,
    pub options: &'a ConversionOptions,
    /// Rows from an earlier scan; reused while a file's version is unchanged.
    pub scan_rows: Option<&'a [ScanRow]>,
    pub concurrency: Option<usize>,
}

/// How one selected file takes part in a batch (the plan's decision).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Converted by the direction's own converter (motion files, and files
    /// the scan could not confirm either way: those fail in the converter).
    Convert,
    /// A confirmed static photo: skipped, counted, a progress row with index 0.
    Static,
    /// A confirmed static photo with an HDR gain map: copied (`.static-hdr`).
    StaticHdr,
    /// A confirmed static photo with PhotoTime set: a time-only copy.
    TimeRepair,
    /// The first member of a planned burst group; converts the whole group.
    BurstLeader,
    /// A later member of a planned burst group; reported with its leader.
    BurstFollower,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Convert => "convert",
            Kind::Static => "static",
            Kind::StaticHdr => "static-hdr",
            Kind::TimeRepair => "time-repair",
            Kind::BurstLeader => "burst-leader",
            Kind::BurstFollower => "burst-follower",
        }
    }
}

/// The pure decisions of a batch: what each selected file is, which files
/// run (and in which order), where each run writes, and whether two of
/// them would write to the same place. [`plan`] makes it from file facts
/// (the selection and the scan rows); [`execute`] carries it out.
#[derive(Clone, Debug)]
pub struct Plan {
    /// The selected files, in selection order (`paths::standard_compare`).
    pub entries: Vec<PathBuf>,
    /// Each entry relative to its target root.
    pub relatives: Vec<String>,
    /// The scan row each decision used (`None`: never inspected).
    pub rows: Vec<Option<ScanRow>>,
    pub kinds: Vec<Kind>,
    /// Leader index → (burst plan, member indices, leader first).
    pub burst_jobs: HashMap<usize, (Value, Vec<usize>)>,
    /// Static entries, ascending: their progress rows come first.
    pub statics: Vec<usize>,
    /// Entries that run, in run order (static entries and followers excluded).
    pub active: Vec<usize>,
    /// The output package or shared directory of each `active` entry.
    pub targets: Vec<PathBuf>,
    /// A flat export targets a directory shared by independently named groups.
    pub flat_namespaces: Vec<Option<String>>,
    /// Progress total: every entry but the static ones.
    pub total: usize,
    /// Two targets fold to the same path (case-insensitively).
    pub clash: bool,
}

/// The message of a [`Plan::clash`].
pub const CLASH: &str = "多个来源映射到同一输出路径，请分批转换";
/// Scan rows given for a different set of files than the selection.
pub const SOURCE_LIST_CHANGED: &str = "来源清单已变化，请重新扫描后转换";

impl Plan {
    /// Original entry indices with conflicting outputs. Followers have no
    /// independent output and are omitted.
    pub(crate) fn conflicting_entries(&self) -> HashSet<usize> {
        conflicting_output_offsets(&self.targets, &self.flat_namespaces)
            .into_iter()
            .map(|offset| self.active[offset])
            .collect()
    }

    /// The entry whose size reserves budget for active item `offset`: a
    /// burst group runs its frames one by one, so it reserves for its
    /// largest member (the last one among equals; unreadable = largest).
    pub fn admission_entry(&self, offset: usize, size: impl Fn(&Path) -> Option<u64>) -> usize {
        let i = self.active[offset];
        self.burst_jobs
            .get(&i)
            .and_then(|(_, indices)| {
                indices
                    .iter()
                    .max_by_key(|j| size(&self.entries[**j]).unwrap_or(u64::MAX))
            })
            .copied()
            .unwrap_or(i)
    }
}

/// Case-insensitive target identity. Outputs sharing a flat directory
/// conflict only when they also share a namespace.
fn conflicting_output_offsets(
    targets: &[PathBuf],
    namespaces: &[Option<String>],
) -> HashSet<usize> {
    let mut first_seen = HashMap::with_capacity(targets.len());
    let mut conflicts = HashSet::new();
    for (offset, (target, namespace)) in targets.iter().zip(namespaces).enumerate() {
        let key = (
            target.to_string_lossy().to_lowercase(),
            namespace.as_deref(),
        );
        match first_seen.entry(key) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(offset);
            }
            std::collections::hash_map::Entry::Occupied(entry) => {
                conflicts.insert(*entry.get());
                conflicts.insert(offset);
            }
        }
    }
    conflicts
}

/// The package suffix of an ordinary entry.
fn suffix(options: &ConversionOptions) -> &'static str {
    if options.direction != "to-apple" {
        ".motionphoto"
    } else if options.output_mode == "auxiliary-only" {
        ".auxiliary-export"
    } else {
        ".livephoto"
    }
}

/// Classifies the entries and places their outputs. Pure: everything it
/// decides comes from `rows` (index-aligned with `entries`), `options`
/// and the target roots (`roots[i]` is where entry `i`'s relative path is
/// mirrored; the whole output folder for a mirrored batch).
pub fn plan(
    entries: Vec<PathBuf>,
    relatives: Vec<String>,
    rows: Vec<Option<ScanRow>>,
    options: &ConversionOptions,
    roots: &[PathBuf],
) -> Plan {
    let mut kinds = vec![Kind::Convert; entries.len()];
    for (i, row) in rows.iter().enumerate() {
        let Some(row) = row else { continue };
        if row.is_static_hdr() && row.burst.is_none() {
            kinds[i] = Kind::StaticHdr;
        }
        if row.confirmed_static && !row.is_static_hdr() && row.burst.is_none() {
            kinds[i] = if options.photo_time.is_some() {
                Kind::TimeRepair
            } else {
                Kind::Static
            };
        }
    }
    // Group work is admitted to the same queue as live/HDR items. A group leader
    // owns the transaction; per-member results are emitted only after publication.
    let plans = if options.burst_plans.is_empty() {
        crate::engine::burst::plans_from_rows(rows.iter().flatten())
    } else {
        options.burst_plans.clone()
    };
    let mut by_group: HashMap<String, Value> = plans
        .into_iter()
        .filter_map(|plan| {
            let id = plan["id"].as_str()?.to_owned();
            Some((id, plan))
        })
        .collect();
    let mut grouped: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        if let Some(id) = row
            .as_ref()
            .and_then(|r| r.burst.as_ref())
            .and_then(|v| v["group_id"].as_str())
        {
            grouped.entry(id.into()).or_default().push(i);
        }
    }
    let mut burst_jobs: HashMap<usize, (Value, Vec<usize>)> = HashMap::new();
    for (id, indices) in grouped {
        if let Some(plan) = by_group.remove(&id) {
            for j in indices.iter().skip(1) {
                kinds[*j] = Kind::BurstFollower;
            }
            kinds[indices[0]] = Kind::BurstLeader;
            burst_jobs.insert(indices[0], (plan, indices));
        }
    }
    let statics: Vec<usize> = (0..entries.len())
        .filter(|i| kinds[*i] == Kind::Static)
        .collect();
    let total = entries.len() - statics.len();
    let active: Vec<usize> = (0..entries.len())
        .filter(|i| !matches!(kinds[*i], Kind::Static | Kind::BurstFollower))
        .collect();
    let suffix = suffix(options);
    let targets: Vec<PathBuf> = active
        .iter()
        .map(|i| {
            let root = &roots[*i];
            if let Some((plan, _)) = burst_jobs.get(i) {
                let parent = Path::new(&relatives[*i]).parent().unwrap_or(Path::new(""));
                let make = crate::engine::burst::source_make(plan);
                let evidence =
                    crate::engine::burst::filename(&paths::file_name(&entries[*i]), make);
                let label = evidence
                    .as_ref()
                    .and_then(|v| v["source_group"].as_str())
                    .unwrap_or("burst");
                let namespace = crate::sha256_hex(plan["id"].to_string().as_bytes());
                return root
                    .join(parent)
                    .join(format!("{}-{}.burst", label, &namespace[..8]));
            }
            if kinds[*i] == Kind::TimeRepair {
                return root.join(format!("{}.time-repair", relatives[*i]));
            }
            root.join(format!(
                "{}{}",
                relatives[*i],
                if kinds[*i] == Kind::StaticHdr {
                    ".static-hdr"
                } else {
                    suffix
                }
            ))
        })
        .collect();
    let flat_namespaces: Vec<_> = active
        .iter()
        .map(|i| {
            let flat = options.folder_export
                && (kinds[*i] != Kind::Convert
                    || options.direction != "to-apple"
                    || options.output_mode == "auxiliary-only");
            flat.then(|| {
                let key = burst_jobs.get(i).and_then(|(p, _)| p["id"].as_str());
                folder_export::namespace(suffix, key.unwrap_or(&entries[*i].to_string_lossy()))
            })
        })
        .collect();
    let targets: Vec<_> = targets
        .into_iter()
        .zip(&active)
        .zip(&flat_namespaces)
        .map(|((target, index), namespace)| {
            if namespace.is_some() {
                roots[*index].clone()
            } else {
                target
            }
        })
        .collect();
    let clash = !conflicting_output_offsets(&targets, &flat_namespaces).is_empty();
    Plan {
        entries,
        relatives,
        rows,
        kinds,
        burst_jobs,
        statics,
        active,
        targets,
        flat_namespaces,
        total,
        clash,
    }
}

/// The scan of one entry inside a run (a row from `scan_rows` is reused
/// while the file's version is unchanged).
fn inspect_file(
    native: &dyn Native,
    direction: &str,
    file: &Path,
    relative: &str,
    cached: Option<&ScanRow>,
    pair_index: &android::PairIndex,
    token: &StopToken,
) -> ScanRow {
    if let Some(cached) = cached {
        if cached.matches_version(SourceVersion::read(file)) {
            return cached.clone();
        }
    }
    if direction == "to-android" {
        android::scan_indexed(native, file, relative, pair_index, token)
    } else if direction == "honor-to-google" {
        super::live::honor_to_google::scan_file(native, file, relative)
    } else if direction == "android-to-android" {
        transfer::scan_file(native, file, relative, None)
    } else {
        scanrow::scan_file(native, file, relative, None)
    }
}

/// Swift `NativeBatch.run(sources:…)`: select, inspect, [`plan`], [`execute`].
pub fn run(
    native: &dyn Native,
    req: &RunRequest,
    token: &StopToken,
    existing_output: Option<&(dyn Fn(&Path, &Path) -> ExistingOutput + Sync)>,
    progress: impl FnMut(&Progress) + Send,
) -> Result<Outcome> {
    let started = Instant::now();
    let options = req.options;
    let destination = paths::normalized(req.output);
    paths::validate_output(req.sources, &destination)?;
    let (base, entries) = if options.direction == "to-android" {
        android::selection(req.sources)?
    } else {
        paths::selection(req.sources)?
    };
    let enumerated = crate::engine::uptime(started);
    if let Some(rows) = req.scan_rows {
        let a: HashSet<PathBuf> = rows.iter().map(|r| paths::normalized(&r.source)).collect();
        let b: HashSet<PathBuf> = entries.iter().cloned().collect();
        if a != b {
            return failure(SOURCE_LIST_CHANGED);
        }
    }
    let relatives: Vec<String> = entries
        .iter()
        .map(|e| paths::relative(e, &base))
        .collect::<Result<_>>()?;
    let snapshot: HashMap<PathBuf, &ScanRow> = req
        .scan_rows
        .unwrap_or(&[])
        .iter()
        .map(|r| (paths::normalized(&r.source), r))
        .collect();
    let pair_index = android::PairIndex::default();
    let mut inspected: Vec<Option<ScanRow>> = vec![None; entries.len()];
    perform(
        &entries,
        worker_limit(true),
        false,
        token,
        |i| {
            inspect_file(
                native,
                &options.direction,
                &entries[i],
                &relatives[i],
                snapshot.get(&entries[i]).copied(),
                &pair_index,
                token,
            )
        },
        |i, row| inspected[i] = Some(row),
    );
    let roots = vec![destination.clone(); entries.len()];
    let plan = plan(entries, relatives, inspected, options, &roots);
    let planned = crate::engine::uptime(started);
    execute_indexed(
        native,
        &plan,
        &Execution {
            destination: &destination,
            options,
            concurrency: req.concurrency,
            started,
            enumerated,
            planned,
        },
        &pair_index,
        token,
        existing_output,
        progress,
    )
}

/// What [`execute`] needs besides the plan.
pub struct Execution<'a> {
    pub destination: &'a Path,
    pub options: &'a ConversionOptions,
    pub concurrency: Option<usize>,
    /// When the run began, and the seconds spent selecting and planning
    /// (the report's performance block).
    pub started: Instant,
    pub enumerated: f64,
    pub planned: f64,
}

/// Carries out a [`Plan`]: static rows first, then the active entries under
/// bounded scheduling, existing-output decisions, and the report.
pub fn execute(
    native: &dyn Native,
    plan: &Plan,
    ctx: &Execution,
    token: &StopToken,
    existing_output: Option<&(dyn Fn(&Path, &Path) -> ExistingOutput + Sync)>,
    progress: impl FnMut(&Progress) + Send,
) -> Result<Outcome> {
    execute_indexed(
        native,
        plan,
        ctx,
        &android::PairIndex::default(),
        token,
        existing_output,
        progress,
    )
}

fn execute_indexed(
    native: &dyn Native,
    plan: &Plan,
    ctx: &Execution,
    pair_index: &android::PairIndex,
    token: &StopToken,
    existing_output: Option<&(dyn Fn(&Path, &Path) -> ExistingOutput + Sync)>,
    mut progress: impl FnMut(&Progress) + Send,
) -> Result<Outcome> {
    let options = ctx.options;
    let destination = ctx.destination;
    let entries = &plan.entries;
    let relatives = &plan.relatives;
    let burst_jobs = &plan.burst_jobs;
    let active = &plan.active;
    let targets = &plan.targets;
    let total = plan.total;
    let mut results: BTreeMap<usize, Value> = BTreeMap::new();
    let mut counts: BTreeMap<String, usize> =
        ["converted", "resumed", "copied", "skipped", "failed"]
            .iter()
            .map(|k| (k.to_string(), 0))
            .collect();
    for i in &plan.statics {
        results.insert(*i, ItemStatus::Skipped.into_report(json!({"classification": "static", "source": s(&entries[*i]), "detail": "静态照片，已跳过"})));
        *counts
            .entry(ItemStatus::Skipped.as_str().into())
            .or_default() += 1;
        progress(&Progress {
            index: 0,
            total,
            relative: relatives[*i].clone(),
            status: "static".into(),
            detail: "静态照片，已跳过".into(),
        });
    }
    if plan.clash {
        return failure(CLASH);
    }
    if !active.is_empty() {
        std::fs::create_dir_all(destination).map_err(|e| io_error(destination, e))?;
    }
    let staging_options =
        plan.flat_namespaces
            .iter()
            .any(Option::is_some)
            .then(|| ConversionOptions {
                export_data_files: true,
                ..options.clone()
            });
    let decision_lock = Mutex::new(());
    let heavy = is_heavy_batch(options, entries, active);
    let workers = ctx.concurrency.unwrap_or_else(|| {
        scheduling::worker_limit_for(false, heavy, &scheduling::Host::current())
    });
    let active_files: Vec<PathBuf> = active.iter().map(|i| entries[*i].clone()).collect();
    // Frames are processed sequentially; reserve for the largest member, not
    // merely the leader's size, while retaining the shared bounded scheduler.
    let admission_files: Vec<PathBuf> = (0..active.len())
        .map(|offset| {
            entries[plan.admission_entry(offset, |p| std::fs::metadata(p).ok().map(|m| m.len()))]
                .clone()
        })
        .collect();
    let mut completed = 0usize;
    let (peak, reserved) = perform(
        &admission_files,
        workers,
        heavy,
        token,
        |offset| {
            let file = &active_files[offset];
            let destination = &targets[offset];
            let namespace = plan.flat_namespaces[offset].as_deref();
            let stage = match namespace
                .map(|_| Stage::new(&destination.join("result")))
                .transpose()
            {
                Ok(stage) => stage,
                Err(e) => return (ItemStatus::Failed, json!({"source":s(file),"detail":e.0})),
            };
            let staged_target = stage.as_ref().map(|s| s.path().join("result"));
            let target = staged_target.as_ref().unwrap_or(destination);
            // Keep the checked manifest in private staging until the flat
            // publication projects it onto the exported subset.
            let mut overwrite = false;
            let mut wait = 0.0;
            if target.exists() {
                if let Some(decide) = existing_output {
                    let waiting = Instant::now();
                    let decision = {
                        let _g = decision_lock.lock().unwrap_or_else(|p| p.into_inner());
                        if token.is_cancelled() {
                            ExistingOutput::Cancel
                        } else {
                            decide(file, target)
                        }
                    };
                    wait = waiting.elapsed().as_secs_f64();
                    match decision {
                        ExistingOutput::Skip => {
                            return (
                                ItemStatus::Skipped,
                                json!({"source": s(file), "output": s(target), "detail": "输出已存在，已按选择跳过；已有文件未改动", "decision_wait_seconds": wait}),
                            )
                        }
                        ExistingOutput::Overwrite => overwrite = true,
                        ExistingOutput::Resume => {}
                        ExistingOutput::Cancel => token.cancel(),
                    }
                }
            }
            if token.is_cancelled() {
                return (ItemStatus::Cancelled, Value::Null);
            }
            let began = Instant::now();
            let timings = Timings::default();
            let kind = plan.kinds[active[offset]];
            let export_data = options.export_data_files;
            let options = if namespace.is_some() {
                staging_options.as_ref().unwrap()
            } else {
                options
            };
            let retain_file_versions = true;
            let outcome = if let Some((bplan, indices)) = burst_jobs.get(&active[offset]) {
                let id = bplan["id"].as_str().unwrap_or("");
                let choice = options.burst_choices.get(id);
                let selected: Vec<_> = indices.iter().map(|i| entries[*i].clone()).collect();
                let invalid_choice = choice.is_some_and(|c| c["signature"] != bplan["signature"]);
                if options.direction != "to-apple" {
                    failure("连拍目前仅支持 Apple 目标")
                } else if options.output_mode != "livephoto"
                    || options.video_track != "primary"
                    || options.cover_index.is_some()
                {
                    failure("连拍不支持实况封面或视频轨选项")
                } else if invalid_choice {
                    failure("连拍成员版本变化，代表帧或独立导出确认已失效")
                } else {
                    crate::engine::burst::convert_package(
                        native,
                        bplan,
                        &selected,
                        crate::engine::burst::Choice {
                            representative: choice.and_then(|c| c["representative"].as_str()),
                            independent: choice.is_some_and(|c| c["independent"] == true),
                        },
                        target,
                        token,
                        overwrite,
                        options.legacy_hdr,
                        options.honor_ehdr,
                        options.exif_file_times,
                        options.photo_time.as_ref(),
                        retain_file_versions,
                    )
                }
            } else if kind == Kind::TimeRepair {
                crate::engine::static_time::convert_package(
                    native,
                    file,
                    target,
                    options,
                    token,
                    overwrite,
                    retain_file_versions,
                )
            } else if kind == Kind::StaticHdr {
                crate::engine::static_hdr::convert_package(
                    native,
                    file,
                    target,
                    options,
                    token,
                    overwrite,
                    &timings,
                    retain_file_versions,
                )
            } else {
                match options.direction.as_str() {
                    "honor-to-google" => super::live::honor_to_google::convert_package(
                        native,
                        file,
                        target,
                        options,
                        token,
                        overwrite,
                        &timings,
                        retain_file_versions,
                    ),
                    "android-to-android" => transfer::convert_package(
                        native,
                        file,
                        target,
                        options,
                        token,
                        overwrite,
                        &timings,
                        retain_file_versions,
                    ),
                    "to-android" => to_android::convert(
                        native,
                        file,
                        target,
                        options,
                        token,
                        overwrite,
                        &timings,
                        pair_index,
                        retain_file_versions,
                    ),
                    _ => super::live::to_apple::convert_package(
                        native,
                        file,
                        target,
                        options,
                        token,
                        overwrite,
                        &timings,
                        retain_file_versions,
                    ),
                }
            };
            let outcome = outcome.and_then(|output| {
                let mut result = output.report;
                let status = if let (Some(namespace), Some(package)) =
                    (namespace, output.package.as_ref())
                {
                    folder_export::batch_publish(
                        target,
                        destination,
                        namespace,
                        export_data,
                        &mut result,
                        package,
                        token,
                        |path| {
                            existing_output.map_or(ExistingOutput::Resume, |decide| {
                                let _guard =
                                    decision_lock.lock().unwrap_or_else(|p| p.into_inner());
                                decide(file, path)
                            })
                        },
                    )?
                } else {
                    if let Some(manifest) = output
                        .package
                        .as_ref()
                        .and_then(|p| p.report_manifest(target))
                    {
                        result["verification"] = manifest.clone();
                    }
                    output.status
                };
                Ok((status, result))
            });
            let (status, mut result) = outcome.unwrap_or_else(|e| {
                (
                    ItemStatus::Failed,
                    json!({"source": s(file), "error": e.0, "detail": e.0}),
                )
            });
            if status.has_output() {
                if !result["verification"].is_object() {
                    if let Ok(manifest) = verify(target) {
                        result["verification"] = manifest;
                    }
                }
                if !result["photo_time"].is_object() {
                    if let Some(time) = result["verification"].get("photo_time").cloned() {
                        if let Some(detail) = result["detail"].as_str() {
                            let records = time["records"].as_array();
                            let count = records
                                .map(|a| a.iter().filter(|v| v["status"] == "written").count())
                                .unwrap_or(0);
                            result["detail"] = json!(format!(
                                "{detail}；PhotoTime 补缺 {count} 个照片资源，其余按记录保留或未识别"
                            ));
                        }
                        result["photo_time"] = time;
                    }
                }
            }
            result["stage_seconds"] = timings.seconds();
            result["conversion_seconds"] = json!(began.elapsed().as_secs_f64());
            result["decision_wait_seconds"] = json!(wait);
            (status, result)
        },
        |offset, (status, result)| {
            if status == ItemStatus::Cancelled
                || (token.is_cancelled() && status == ItemStatus::Failed)
            {
                return;
            }
            let index = active[offset];
            let indices = burst_jobs
                .get(&index)
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| vec![index]);
            let result = status.into_report(result);
            for index in indices {
                let mut detail = result["detail"].as_str().unwrap_or("").to_string();
                let mut item = result.clone();
                item["source"] = s(&entries[index]);
                if let Some(member) = result["burst"]["members"]
                    .as_array()
                    .and_then(|v| v.iter().find(|m| m["source"] == s(&entries[index])))
                {
                    if member["hdr"].is_object() {
                        item["hdr_summary"] = result["hdr"].clone();
                        item["hdr"] = member["hdr"].clone();
                        detail =
                            format!("{}；本帧 {}", detail, super::hdr::summary(&member["hdr"]));
                        item["detail"] = json!(detail);
                    }
                }
                results.insert(index, item);
                let count_kind =
                    if result["processing_kind"] == "original-copy" && status.has_output() {
                        "copied"
                    } else {
                        status.as_str()
                    };
                *counts.entry(count_kind.into()).or_default() += 1;
                completed += 1;
                progress(&Progress {
                    index: completed,
                    total,
                    relative: relatives[index].clone(),
                    status: status.as_str().to_owned(),
                    detail,
                });
            }
        },
    );
    let stamp = iso8601_now().replace(':', "-");
    let report = options
        .export_data_files
        .then(|| destination.join(format!("report-{stamp}-{}.json", &uuid()[..6])));
    let metrics = json!({
        "enumeration_seconds": ctx.enumerated,
        "planning_seconds": ctx.planned - ctx.enumerated,
        "total_seconds": crate::engine::uptime(ctx.started),
        "worker_limit": workers,
        "peak_in_flight": peak,
        "peak_reserved_bytes": reserved,
        "static_skipped": plan.statics.len(),
        "conversion_entries": total,
        "completed_entries": completed,
    });
    let data = json!({
        "counts": counts,
        "cancelled": token.is_cancelled(),
        "files": results.into_values().collect::<Vec<_>>(),
        "performance": metrics,
    });
    if let Some(r) = &report {
        std::fs::create_dir_all(destination).map_err(|e| io_error(destination, e))?;
        write_json(&data, r)?;
    }
    Ok(Outcome {
        counts,
        report,
        report_data: data,
        cancelled: token.is_cancelled(),
    })
}

/// UTC time as `YYYY-MM-DDTHH:MM:SSZ` (Swift `ISO8601DateFormatter`).
pub fn iso8601_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}
