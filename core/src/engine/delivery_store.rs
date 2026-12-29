//! Cross-platform delivery store, task persistence, deduplication ledger,
//! delivery collection, share staging, and safe cache cleanup.
//!
//! Migrates the core data models and persistence/state-machine rules from
//! `apple/macos/Sources/DeliveryModels.swift` into the shared Rust core so
//! macOS, iOS, and Linux share one implementation with 100% JSON compatibility
//! for existing `task.json`, `imports.json`, and `inspected.json` histories.

use crate::engine::decisions::{batch_outcome, file_export, settings as settings_decisions};
use crate::engine::identity::SourceVersion;
use crate::engine::{batch, failure, hash_file, output, paths, sorted, uuid, StopToken};
use crate::{Error, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

pub const DEFAULT_SHARE_STATE: &str = "待共享";
pub const DEFAULT_EXPORT_STATE: &str = "待处理";

pub const IMPORT_STATE_PENDING: &str = "pending";
pub const IMPORT_STATE_SUBMITTING: &str = "submitting";
pub const IMPORT_STATE_CREATED: &str = "created";
pub const IMPORT_STATE_COMPLETED: &str = "completed";
pub const IMPORT_STATE_NEEDS_REVIEW: &str = "needs-review";

/// Compact `imports.wal.jsonl` back into `imports.json` after this many
/// appended WAL records.
const WAL_COMPACT_THRESHOLD: usize = 256;

fn default_share_state() -> String {
    DEFAULT_SHARE_STATE.to_string()
}

fn default_export_state() -> String {
    DEFAULT_EXPORT_STATE.to_string()
}

struct ImportsCache {
    records: BTreeMap<String, LibraryImportRecord>,
    base_stamp: Option<SourceVersion>,
    wal_stamp: Option<SourceVersion>,
    wal_entries: usize,
}

#[derive(Default)]
struct RootStoreState {
    imports: Option<ImportsCache>,
}

static STORE_STATES: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<RootStoreState>>>>> =
    OnceLock::new();

fn state_for_root(root: &Path) -> Arc<Mutex<RootStoreState>> {
    let key = paths::normalized(root);
    let table = STORE_STATES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = table.lock().unwrap_or_else(|p| p.into_inner());
    map.entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(RootStoreState::default())))
        .clone()
}

/// Validates a canonical 8-4-4-4-12 UUID string (matching Swift `UUID(uuidString:)`).
pub fn is_valid_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn canonical_compact_json(value: &Value) -> Result<Vec<u8>> {
    serde_json::to_vec(&sorted(value)).map_err(|e| Error::new(format!("JSON 编码失败：{e}")))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LibraryOrigin {
    #[serde(rename = "assetID")]
    pub asset_id: String,
    pub version: String,
    pub edited: bool,
    pub filename: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latitude: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longitude: Option<f64>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeliveredBurstMember {
    pub source: String,
    pub file: String,
    pub index: i64,
    pub source_cover: bool,
    pub representative: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo_identifier: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeliveredBurst {
    pub group_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
    pub independent: bool,
    pub members: Vec<DeliveredBurstMember>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeliveredFile {
    pub source: String,
    pub folder: String,
    pub files: Vec<String>,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<LibraryOrigin>,
    #[serde(default)]
    pub hashes: BTreeMap<String, String>,
    #[serde(
        rename = "standaloneHDR",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub standalone_hdr: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchanged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst: Option<DeliveredBurst>,
    /// Opaque engine verification JSON encoded as base64 (matching Swift `Data`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl DeliveredFile {
    /// Verifies every file in `files ∪ hashes.keys` matches its recorded SHA-256 hash.
    pub fn verify(&self) -> Result<()> {
        let mut all_paths: BTreeSet<&str> = self.files.iter().map(String::as_str).collect();
        for path in self.hashes.keys() {
            all_paths.insert(path.as_str());
        }
        for file in all_paths {
            let file_name = Path::new(file)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| file.to_string());
            let Some(expected) = self.hashes.get(file) else {
                return failure(format!(
                    "输出文件已改变或缺少校验记录，请重新转换：{file_name}"
                ));
            };
            match hash_file(Path::new(file)) {
                Ok(actual) if actual == *expected => {}
                _ => {
                    return failure(format!(
                        "输出文件已改变或缺少校验记录，请重新转换：{file_name}"
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileExportRecord {
    pub kind: String,
    pub output: String,
    /// Base64-encoded JSON request bytes (matching Swift `Data`).
    pub request: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plans: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<String>,
    #[serde(default)]
    pub counts: BTreeMap<String, i64>,
    #[serde(default = "default_export_state")]
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeliveryTask {
    #[serde(default = "uuid")]
    pub id: String,
    /// Seconds since Apple reference date (2001-01-01T00:00:00Z), matching Swift `Date` Codable.
    #[serde(default)]
    pub created: f64,
    pub settings: Value,
    pub output: String,
    #[serde(default)]
    pub results: Vec<DeliveredFile>,
    #[serde(rename = "shareFiles", default)]
    pub share_files: Vec<String>,
    #[serde(rename = "shareState", default = "default_share_state")]
    pub share_state: String,
    #[serde(rename = "importSummary", default)]
    pub import_summary: String,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(
        rename = "recordHistory",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub record_history: Option<bool>,
    #[serde(
        rename = "processingCounts",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub processing_counts: Option<BTreeMap<String, i64>>,
    #[serde(
        rename = "originalExport",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub original_export: Option<FileExportRecord>,
    #[serde(
        rename = "resultExport",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub result_export: Option<FileExportRecord>,
    #[serde(
        rename = "originalStaging",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub original_staging: Option<FileExportRecord>,
    #[serde(
        rename = "originalResults",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub original_results: Vec<DeliveredFile>,
    #[serde(
        rename = "preparationError",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub preparation_error: Option<String>,
    #[serde(
        rename = "libraryOriginalReport",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub library_original_report: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl DeliveryTask {
    pub fn result_summary(&self) -> String {
        let photos: usize = self
            .results
            .iter()
            .map(|r| r.burst.as_ref().map_or(1, |b| b.members.len()))
            .sum();
        let groups = self
            .results
            .iter()
            .filter(|r| r.burst.as_ref().and_then(|b| b.uuid.as_ref()).is_some())
            .count();
        if groups > 0 {
            format!("{photos} 张 · {groups} 组连拍")
        } else {
            format!("{photos} 张")
        }
    }

    pub fn processing_summary(&self) -> String {
        let Some(counts) = &self.processing_counts else {
            return String::new();
        };
        let n = |k: &str| counts.get(k).copied().unwrap_or(0);
        format!(
            "转换 {} · 原样输出 {} · 已有 {} · 跳过 {} · 失败 {}",
            n("converted"),
            n("copied"),
            n("resumed"),
            n("skipped"),
            n("failed")
        )
    }

    pub fn can_share(&self) -> bool {
        if self.results.is_empty() && self.original_results.is_empty() {
            return false;
        }
        let direction = self
            .settings
            .get("direction")
            .and_then(Value::as_str)
            .unwrap_or("to-apple");
        settings_decisions::exports_android(direction)
            || self.results.iter().any(|r| r.burst.is_some())
    }

    pub fn keeps_history(&self) -> bool {
        // Legacy records predate this option and remain readable and updatable.
        self.record_history != Some(false)
    }

    pub fn has_record(&self) -> bool {
        !self.results.is_empty()
            || self.original_export.is_some()
            || self.original_staging.is_some()
            || self.preparation_error.is_some()
            || self.library_original_report.is_some()
    }

    pub fn view_json(&self) -> Value {
        json!({
            "result_summary": self.result_summary(),
            "processing_summary": self.processing_summary(),
            "can_share": self.can_share(),
            "has_record": self.has_record(),
        })
    }
}

/// The fields needed for startup and history rows. Full records are loaded on demand.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskSummary {
    pub id: String,
    pub created: f64,
    pub output: String,
    pub direction: Option<String>,
    pub vendor: Option<String>,
    pub has_results: bool,
    pub has_record: bool,
    pub can_share: bool,
    pub result_summary: String,
}

impl From<&DeliveryTask> for TaskSummary {
    fn from(task: &DeliveryTask) -> Self {
        Self {
            id: task.id.clone(),
            created: task.created,
            output: task.output.clone(),
            direction: task.settings["direction"].as_str().map(str::to_owned),
            vendor: task.settings["vendor"].as_str().map(str::to_owned),
            has_results: !task.results.is_empty(),
            has_record: task.has_record(),
            can_share: task.can_share(),
            result_summary: task.result_summary(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredTaskSummary {
    version: SourceVersion,
    summary: TaskSummary,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LibraryImportRecord {
    pub key: String,
    #[serde(rename = "assetID", default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(rename = "albumID", default, skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    pub state: String,
    #[serde(default)]
    pub message: String,
    #[serde(rename = "assetIDs", default, skip_serializing_if = "Option::is_none")]
    pub asset_ids: Option<Vec<String>>,
    #[serde(
        rename = "burstIdentifier",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub burst_identifier: Option<String>,
    #[serde(
        rename = "representativeAssetID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub representative_asset_id: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl LibraryImportRecord {
    pub fn pending(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            asset_id: None,
            album_id: None,
            state: IMPORT_STATE_PENDING.to_string(),
            message: String::new(),
            asset_ids: None,
            burst_identifier: None,
            representative_asset_id: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Persistent delivery store rooted at an app-owned directory.
/// Reading history never creates directories; writes are atomic and validated.
pub struct DeliveryStore {
    root: PathBuf,
}

impl DeliveryStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn tasks_dir(&self) -> PathBuf {
        self.root.join("Tasks")
    }

    pub fn task_folder(&self, id: &str) -> PathBuf {
        self.tasks_dir().join(id)
    }

    fn imports_path(&self) -> PathBuf {
        self.root.join("imports.json")
    }

    fn imports_wal_path(&self) -> PathBuf {
        self.root.join("imports.wal.jsonl")
    }

    fn inspected_path(&self) -> PathBuf {
        self.root.join("inspected.json")
    }

    fn pending_path(&self) -> PathBuf {
        self.root.join("pending-inspections.json")
    }

    fn load_pending(&self) -> Result<BTreeMap<String, BTreeMap<String, String>>> {
        let path = self.pending_path();
        match std::fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data).map_err(|e| Error::new(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(crate::engine::io_error(&path, e)),
        }
    }

    fn queue_inspections(&self, scope: &str, versions: BTreeMap<String, String>) -> Result<()> {
        if versions.is_empty() {
            return Ok(());
        }
        let state_lock = state_for_root(&self.root);
        let _guard = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut pending = self.load_pending()?;
        pending.entry(scope.into()).or_default().extend(versions);
        crate::engine::write_json_compact(&pending, &self.pending_path())
    }

    pub(super) fn validated_task_folder(&self, id: &str) -> Result<PathBuf> {
        if !is_valid_uuid(id) {
            return failure("任务标识无效");
        }
        let tasks_dir = self.tasks_dir();
        let folder = tasks_dir.join(id);
        let expected_parent = paths::normalized(&tasks_dir);
        let actual_parent = folder.parent().map(paths::normalized).unwrap_or_default();
        if actual_parent != expected_parent {
            return failure("任务路径无效");
        }
        Ok(folder)
    }

    pub fn save_task(&self, task: &DeliveryTask) -> Result<()> {
        if !task.keeps_history() {
            return Ok(());
        }
        let state_lock = state_for_root(&self.root);
        let _guard = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        let folder = self.validated_task_folder(&task.id)?;
        let detail = folder.join("task.json");
        if let Some(version) = crate::engine::write_json_compact_observed(task, &detail)? {
            if SourceVersion::read(&detail) == Some(version) {
                Self::cache_summary(&folder, version, &TaskSummary::from(task));
            }
        }
        Ok(())
    }

    fn cache_summary(folder: &Path, version: SourceVersion, summary: &TaskSummary) {
        // This cache is disposable. A failed write cannot invalidate the task.
        let _ = crate::engine::write_json_compact(
            &StoredTaskSummary {
                version,
                summary: summary.clone(),
            },
            &folder.join("task-summary.json"),
        );
    }

    fn read_task(folder: &Path, id: &str) -> Option<DeliveryTask> {
        let data = std::fs::read(folder.join("task.json")).ok()?;
        let task: DeliveryTask = serde_json::from_slice(&data).ok()?;
        (task.id == id).then_some(task)
    }

    pub fn task(&self, id: &str) -> Result<Option<DeliveryTask>> {
        let state_lock = state_for_root(&self.root);
        let _guard = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        Ok(Self::read_task(&self.validated_task_folder(id)?, id))
    }

    fn list_task_entries<T>(&self, read: impl Fn(&Path, &str) -> Option<T>) -> Vec<T> {
        let state_lock = state_for_root(&self.root);
        let _guard = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        let Ok(entries) = std::fs::read_dir(self.tasks_dir()) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let folder = entry.path();
                let id = folder.file_name()?.to_str()?;
                if !is_valid_uuid(id) {
                    return None;
                }
                read(&folder, id)
            })
            .collect()
    }

    pub fn tasks(&self) -> Vec<DeliveryTask> {
        let mut tasks = self.list_task_entries(Self::read_task);
        tasks.sort_by(|a, b| b.created.total_cmp(&a.created));
        tasks
    }

    pub fn task_summaries(&self) -> Vec<TaskSummary> {
        let mut summaries = self.list_task_entries(|folder, id| {
            let detail = folder.join("task.json");
            let version = cfg!(unix).then(|| SourceVersion::read(&detail)).flatten();
            if let Some(version) = version {
                if let Ok(bytes) = std::fs::read(folder.join("task-summary.json")) {
                    if let Ok(cached) = serde_json::from_slice::<StoredTaskSummary>(&bytes) {
                        if cached.version == version
                            && cached.summary.id == id
                            && SourceVersion::read(&detail) == Some(version)
                        {
                            return Some(cached.summary);
                        }
                    }
                }
            }
            let summary = TaskSummary::from(&Self::read_task(folder, id)?);
            if let Some(version) = version {
                // Only cache an old-format file if the exact file we loaded
                // still occupies its path, and never write into an alias.
                if SourceVersion::read(&detail) == Some(version)
                    && SourceVersion::read_directory(folder).is_some()
                {
                    Self::cache_summary(folder, version, &summary);
                }
            }
            Some(summary)
        });
        summaries.sort_by(|a, b| b.created.total_cmp(&a.created));
        summaries
    }

    fn corrupt_imports_error() -> Error {
        Error::new("图库去重记录不可读，已停止写入以避免重复导入；请保留记录并检查。")
    }

    /// Ensures the in-memory `imports` index matches on-disk `imports.json` +
    /// `imports.wal.jsonl` (verified via `SourceVersion` = size + mtime + ino).
    /// Replays any uncompacted WAL entries on cold load or external change.
    fn ensure_imports_loaded<'a>(
        &self,
        state: &'a mut RootStoreState,
    ) -> Result<&'a mut ImportsCache> {
        let base_path = self.imports_path();
        let wal_path = self.imports_wal_path();
        let cur_base = SourceVersion::read(&base_path);
        let cur_wal = SourceVersion::read(&wal_path);

        let is_fresh = state
            .imports
            .as_ref()
            .is_some_and(|c| c.base_stamp == cur_base && c.wal_stamp == cur_wal);
        if is_fresh {
            return Ok(state.imports.as_mut().expect("checked fresh"));
        }

        // Invalidate stale cache before reloading so a corrupt file never falls
        // back to stale in-memory state.
        state.imports = None;

        let mut records: BTreeMap<String, LibraryImportRecord> = match std::fs::read(&base_path) {
            Ok(data) => serde_json::from_slice(&data).map_err(|_| Self::corrupt_imports_error())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(_) => return Err(Self::corrupt_imports_error()),
        };

        let mut wal_entries = 0usize;
        match std::fs::read(&wal_path) {
            Ok(data) => {
                let ends_with_newline = data.ends_with(b"\n");
                let mut lines = data.split(|&b| b == b'\n').peekable();
                while let Some(raw_line) = lines.next() {
                    let is_last = lines.peek().is_none();
                    let trimmed = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
                    if trimmed.is_empty() {
                        continue;
                    }
                    match serde_json::from_slice::<LibraryImportRecord>(trimmed) {
                        Ok(record) => {
                            records.insert(record.key.clone(), record);
                            wal_entries += 1;
                        }
                        Err(_) if is_last && !ends_with_newline => {
                            // Tolerate a truncated trailing WAL line from a crash mid-append.
                            break;
                        }
                        Err(_) => return Err(Self::corrupt_imports_error()),
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(Self::corrupt_imports_error()),
        }

        state.imports = Some(ImportsCache {
            records,
            base_stamp: cur_base,
            wal_stamp: cur_wal,
            wal_entries,
        });
        Ok(state.imports.as_mut().expect("just inserted"))
    }

    fn append_wal_and_update(
        &self,
        cache: &mut ImportsCache,
        records: &[LibraryImportRecord],
    ) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        let wal_path = self.imports_wal_path();
        if let Some(parent) = wal_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| crate::engine::io_error(parent, e))?;
            }
        }
        let mut buf = Vec::with_capacity(records.len() * 160);
        for record in records {
            serde_json::to_writer(&mut buf, record)
                .map_err(|e| Error::new(format!("JSON 编码失败：{e}")))?;
            buf.push(b'\n');
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&wal_path)
            .map_err(|e| crate::engine::io_error(&wal_path, e))?;
        file.write_all(&buf)
            .and_then(|()| file.flush())
            .map_err(|e| crate::engine::io_error(&wal_path, e))?;

        for record in records {
            cache.records.insert(record.key.clone(), record.clone());
        }
        cache.wal_entries += records.len();
        cache.wal_stamp = SourceVersion::read(&wal_path);

        if cache.wal_entries >= WAL_COMPACT_THRESHOLD {
            self.compact_imports_cache(cache)?;
        }
        Ok(())
    }

    fn compact_imports_cache(&self, cache: &mut ImportsCache) -> Result<()> {
        let base_path = self.imports_path();
        let wal_path = self.imports_wal_path();
        crate::engine::write_json_compact(&cache.records, &base_path)?;
        match std::fs::remove_file(&wal_path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(crate::engine::io_error(&wal_path, e)),
        }
        cache.base_stamp = SourceVersion::read(&base_path);
        cache.wal_stamp = None;
        cache.wal_entries = 0;
        Ok(())
    }

    /// Compacts any pending `imports.wal.jsonl` entries into `imports.json`.
    pub fn compact_imports(&self) -> Result<()> {
        let state_lock = state_for_root(&self.root);
        let mut state = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        let cache = self.ensure_imports_loaded(&mut state)?;
        if cache.wal_entries > 0 || self.imports_wal_path().exists() {
            self.compact_imports_cache(cache)?;
        }
        Ok(())
    }

    pub fn validate_imports(&self) -> Result<()> {
        let state_lock = state_for_root(&self.root);
        let mut state = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        self.ensure_imports_loaded(&mut state).map(|_| ())
    }

    pub fn records(&self) -> BTreeMap<String, LibraryImportRecord> {
        let state_lock = state_for_root(&self.root);
        let mut state = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        self.ensure_imports_loaded(&mut state)
            .map(|c| c.records.clone())
            .unwrap_or_default()
    }

    pub fn record(&self, key: &str) -> Result<Option<LibraryImportRecord>> {
        let state_lock = state_for_root(&self.root);
        let mut state = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        let cache = self.ensure_imports_loaded(&mut state)?;
        Ok(cache.records.get(key).cloned())
    }

    pub fn records_for_keys(
        &self,
        keys: &[String],
    ) -> Result<BTreeMap<String, LibraryImportRecord>> {
        let state_lock = state_for_root(&self.root);
        let mut state = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        let cache = self.ensure_imports_loaded(&mut state)?;
        let mut out = BTreeMap::new();
        for key in keys {
            if let Some(rec) = cache.records.get(key) {
                out.insert(key.clone(), rec.clone());
            }
        }
        Ok(out)
    }

    pub fn save_record(&self, record: &LibraryImportRecord) -> Result<()> {
        self.save_records_batch(std::slice::from_ref(record))
    }

    /// Claims a delivery key before the host attaches resources to its native
    /// transaction. A competing window cannot overwrite a submitted record.
    pub fn claim_import(&self, record: LibraryImportRecord) -> Result<()> {
        let state_lock = state_for_root(&self.root);
        let mut state = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        let cache = self.ensure_imports_loaded(&mut state)?;
        if record.state != IMPORT_STATE_SUBMITTING
            || (record.asset_id.is_none() && record.asset_ids.as_ref().is_none_or(Vec::is_empty))
            || cache.records.get(&record.key).is_some_and(|old| {
                old.state != IMPORT_STATE_PENDING
                    || old.asset_id.is_some()
                    || old.asset_ids.is_some()
            })
        {
            return failure("此照片已有入库记录，可重试关联相册");
        }
        self.append_wal_and_update(cache, std::slice::from_ref(&record))
    }

    pub fn save_records_batch(&self, records: &[LibraryImportRecord]) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        let state_lock = state_for_root(&self.root);
        let mut state = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        let cache = self.ensure_imports_loaded(&mut state)?;
        self.append_wal_and_update(cache, records)
    }

    pub fn generated_asset_ids(&self) -> BTreeSet<String> {
        let state_lock = state_for_root(&self.root);
        let mut state = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        self.ensure_imports_loaded(&mut state)
            .map(|c| {
                c.records
                    .values()
                    .filter_map(|r| r.asset_id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn inspection_history(&self) -> Option<BTreeMap<String, String>> {
        let state_lock = state_for_root(&self.root);
        let _guard = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        let data = std::fs::read(self.inspected_path()).ok()?;
        serde_json::from_slice(&data).ok()
    }

    pub fn inspection_version(&self, id: &str, scope: &str) -> Option<String> {
        self.inspection_history()?
            .get(&format!("{scope}|{id}"))
            .cloned()
    }

    pub fn mark_inspected(&self, id: &str, version: &str, scope: &str) -> Result<()> {
        self.record_inspected_batch(&[(id, version)], scope)
    }

    pub fn record_inspected_batch<S1: AsRef<str>, S2: AsRef<str>>(
        &self,
        entries: &[(S1, S2)],
        scope: &str,
    ) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let state_lock = state_for_root(&self.root);
        let _guard = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        let path = self.inspected_path();
        let mut map: BTreeMap<String, String> = std::fs::read(&path)
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default();
        for (id, version) in entries {
            map.insert(
                format!("{scope}|{}", id.as_ref()),
                version.as_ref().to_string(),
            );
        }
        crate::engine::write_json_compact(&map, &path)?;
        let mut pending = self.load_pending()?;
        if let Some(versions) = pending.get_mut(scope) {
            for (id, version) in entries {
                if versions.get(id.as_ref()).map(String::as_str) == Some(version.as_ref()) {
                    versions.remove(id.as_ref());
                }
            }
            if versions.is_empty() {
                pending.remove(scope);
            }
            crate::engine::write_json_compact(&pending, &self.pending_path())?;
        }
        Ok(())
    }

    /// Removes only the app-owned task cache directory (`Tasks/{task_id}`).
    /// Never removes active tasks, invalid/traversal task IDs, or user-selected output paths.
    pub fn remove_task(&self, task_id: &str, active: &HashSet<String>) -> Result<()> {
        let state_lock = state_for_root(&self.root);
        let _guard = state_lock.lock().unwrap_or_else(|p| p.into_inner());
        let folder = self.validated_task_folder(task_id)?;
        if active.contains(task_id) {
            return failure("任务仍在读取或共享，暂不能清理");
        }
        if folder.exists() {
            std::fs::remove_dir_all(&folder).map_err(|e| crate::engine::io_error(&folder, e))?;
        }
        Ok(())
    }

    /// Stages verified files into `Tasks/{id}/Shared Files` for system sharing.
    /// Archived items (bursts and legacy manual-cover backups) are zipped with
    /// collision-safe names; normal items preserve the `.MP` Motion Photo suffix
    /// on collision and reuse hash-verified cached copies on retry.
    pub fn stage_share(&self, task: &mut DeliveryTask, token: &StopToken) -> Result<Vec<String>> {
        self.stage_share_at(task, token, None)
    }

    fn stage_share_at(
        &self,
        task: &mut DeliveryTask,
        token: &StopToken,
        scratch: Option<&Path>,
    ) -> Result<Vec<String>> {
        if !task.keeps_history() && scratch.is_none() {
            return failure("缺少有效的临时交付目录");
        }
        let staging = scratch.map(DeliveryStore::new);
        let task_dir = staging
            .as_ref()
            .unwrap_or(self)
            .validated_task_folder(&task.id)?;
        let shared_dir = task_dir.join("Shared Files");
        // A native share uses a fresh temporary root for every invocation.
        // Clean partial preparation on all failures, including cancellation.
        let mut cleanup = scratch.map(|_| TempDirGuard(task_dir.clone()));
        std::fs::create_dir_all(&shared_dir)
            .map_err(|e| crate::engine::io_error(&shared_dir, e))?;

        let mut original_keys = HashSet::new();
        let items: Vec<_> = task
            .results
            .iter()
            .chain(
                task.original_results
                    .iter()
                    .filter(|f| original_keys.insert(&f.key)),
            )
            .collect();
        if items.is_empty() {
            return failure("没有可共享的文件");
        }
        for item in &items {
            if token.is_cancelled() {
                return failure("共享准备已停止；文件保留");
            }
            item.verify()?;
        }

        let mut names: HashSet<String> = HashSet::new();
        let mut staged: Vec<String> = Vec::new();

        let archived: Vec<&DeliveredFile> = items
            .iter()
            .copied()
            .filter(|item| {
                item.burst.is_some()
                    || (item.unchanged && item.files.len() == 2)
                    || item.hashes.keys().any(|p| {
                        Path::new(p).file_name().and_then(|n| n.to_str())
                            == Some("source-original.bin")
                    })
            })
            .collect();

        for item in &archived {
            if token.is_cancelled() {
                return failure("共享准备已停止；文件保留");
            }
            let work = task_dir.join(format!("Share-{}", uuid()));
            let stem = Path::new(&item.source)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let bundle_name = format!(
                "{stem}{}",
                if item.burst.is_none() {
                    ".livephoto"
                } else {
                    ".burst"
                }
            );
            let bundle = work.join(&bundle_name);
            std::fs::create_dir_all(&bundle).map_err(|e| crate::engine::io_error(&bundle, e))?;
            let _cleanup = TempDirGuard(work.clone());

            let expected_folder = paths::normalized(Path::new(&item.folder));
            for (path, expected_hash) in &item.hashes {
                let source = Path::new(path);
                let actual_parent = source.parent().map(paths::normalized).unwrap_or_default();
                if actual_parent != expected_folder {
                    return failure("附属数据路径无效");
                }
                let Some(file_name) = source.file_name() else {
                    return failure("附属数据路径无效");
                };
                let target = bundle.join(file_name);
                crate::engine::copy_file_reflink_or_copy(source, &target)?;
                if hash_file(&target)? != *expected_hash {
                    return failure("附属数据共享副本校验失败");
                }
            }

            let mut name = format!("{bundle_name}.zip");
            let mut index = 1usize;
            while names.contains(&name.to_lowercase()) {
                index += 1;
                name = format!("{bundle_name} ({index}).zip");
            }
            names.insert(name.to_lowercase());

            let temporary = work.join("result.zip");
            create_zip_archive(&bundle, &temporary)?;
            if token.is_cancelled() {
                return failure("完整结果共享准备未完成；原输出保留");
            }
            let target = shared_dir.join(&name);
            if target.exists() {
                std::fs::remove_file(&target).map_err(|e| crate::engine::io_error(&target, e))?;
            }
            std::fs::rename(&temporary, &target)
                .map_err(|e| crate::engine::io_error(&target, e))?;
            staged.push(target.to_string_lossy().into_owned());
        }

        let archived_keys: HashSet<&str> = archived.iter().map(|i| i.key.as_str()).collect();
        for item in items {
            if archived_keys.contains(item.key.as_str()) {
                continue;
            }
            for file in &item.files {
                if token.is_cancelled() {
                    return failure("共享准备已停止；文件保留");
                }
                let source = Path::new(file);
                let ext = source
                    .extension()
                    .map(|e| e.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut stem = source
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let motion_marker = stem.ends_with(".MP");
                if motion_marker {
                    stem.truncate(stem.len() - 3);
                }
                let base_name = source
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut name = base_name;
                let mut index = 1usize;
                while names.contains(&name.to_lowercase()) {
                    index += 1;
                    name = format!(
                        "{stem} ({index}){}{ext}",
                        if motion_marker { ".MP." } else { "." }
                    );
                }
                names.insert(name.to_lowercase());

                let target = shared_dir.join(&name);
                let expected = hash_file(source)?;
                if target.exists() {
                    if hash_file(&target)? != expected {
                        return failure("共享缓存与输出不一致，请创建新任务");
                    }
                } else {
                    crate::engine::copy_file_reflink_or_copy(source, &target)?;
                }
                if hash_file(&target)? != expected {
                    return failure("共享副本校验失败");
                }
                staged.push(target.to_string_lossy().into_owned());
            }
        }

        if scratch.is_some() {
            task.share_files.clear();
        } else {
            task.share_files.clone_from(&staged);
        }
        self.save_task(task)?;
        if let Some(guard) = cleanup.take() {
            guard.keep();
        }
        Ok(staged)
    }
}

struct TempDirGuard(PathBuf);
impl TempDirGuard {
    fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn create_zip_archive(bundle: &Path, archive: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("/usr/bin/ditto")
            .arg("-c")
            .arg("-k")
            .arg("--keepParent")
            .arg(bundle)
            .arg(archive)
            .status()
            .map_err(|e| crate::engine::io_error(archive, e))?;
        if !status.success() {
            return failure("完整结果共享准备未完成；原输出保留");
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let parent = bundle.parent().unwrap_or(Path::new("."));
        let name = bundle
            .file_name()
            .ok_or_else(|| Error::new("完整结果共享准备未完成；原输出保留"))?;
        let status = std::process::Command::new("zip")
            .arg("-r")
            .arg("-q")
            .arg(archive)
            .arg(name)
            .current_dir(parent)
            .status()
            .map_err(|e| crate::engine::io_error(archive, e))?;
        if !status.success() {
            return failure("完整结果共享准备未完成；原输出保留");
        }
        Ok(())
    }
}

/// Computes dedupe keys for items. Each item may supply either `origin`,
/// `source_sha256`, or `source_path` (which Rust hashes directly).
pub fn compute_keys(items: &[Value]) -> Result<Vec<String>> {
    let mut keys = Vec::with_capacity(items.len());
    for item in items {
        if item.get("origin").is_some_and(Value::is_object)
            || item.get("source_sha256").is_some_and(Value::is_string)
        {
            keys.push(file_export::delivery_key(item)?);
        } else if let Some(source_path) = item.get("source_path").and_then(Value::as_str) {
            let mut hydrated = item.clone();
            if let Some(obj) = hydrated.as_object_mut() {
                obj.insert(
                    "source_sha256".to_string(),
                    json!(hash_file(Path::new(source_path))?),
                );
            }
            keys.push(file_export::delivery_key(&hydrated)?);
        } else {
            return failure("delivery key: neither origin nor source_sha256");
        }
    }
    Ok(keys)
}

fn verify_output(folder: &Path, verification: Option<&Value>) -> Result<Value> {
    if let Some(v) = verification.filter(|v| v.is_object()) {
        output::verify_manifest(folder, v)?;
        Ok(v.clone())
    } else {
        batch::verify(folder)
    }
}

/// Collects verified `DeliveredFile` entries from a completed batch report.
/// Mirrors Swift `DeliveryStore.collect(_:settings:origins:)`.
pub fn collect(req: &Value) -> Result<Vec<DeliveredFile>> {
    let report_data = &req["report_data"];
    let entries = batch_outcome::files(&report_data["files"]);
    let settings = &req["settings"];
    let direction = settings["direction"].as_str().unwrap_or("to-apple");
    let exports_android = settings_decisions::exports_android(direction);
    let container = settings["container"].as_str().unwrap_or("jpeg");
    let export_mode = settings["export_mode"].as_str().unwrap_or("livephoto");
    let output_mode = settings["output_mode"].as_str().unwrap_or("livephoto");
    let base_options = settings["options"].as_object().cloned().unwrap_or_default();

    let cover_selections: HashMap<String, i64> = settings["cover_selections"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_i64().map(|n| (k.clone(), n)))
                .collect()
        })
        .unwrap_or_default();
    let manual_covers: HashMap<String, Value> = settings["manual_covers"]
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();

    let mut origins_by_source: HashMap<String, LibraryOrigin> = HashMap::new();
    if let Some(map) = req["origins"].as_object() {
        for (raw_path, val) in map {
            if let Ok(origin) = serde_json::from_value::<LibraryOrigin>(val.clone()) {
                let norm = paths::normalized(Path::new(raw_path))
                    .to_string_lossy()
                    .into_owned();
                origins_by_source.entry(norm).or_insert(origin);
            }
        }
    }

    // Batch-compute dedupe keys for all non-burst entries that will be delivered.
    let mut keyed: Vec<(usize, Value)> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let status = entry["status"].as_str().unwrap_or("");
        if !matches!(status, "converted" | "resumed") {
            continue;
        }
        let Some(source) = entry["source"].as_str() else {
            continue;
        };
        if entry["output"].as_str().is_none() || entry["burst"].is_object() {
            continue;
        }
        let standalone = entry["output_files"]
            .as_object()
            .and_then(|m| m.get("static"))
            .and_then(Value::as_str)
            .is_some();
        if !standalone && !exports_android && export_mode == "auxiliary-only" {
            continue;
        }
        let norm_source = paths::normalized(Path::new(source))
            .to_string_lossy()
            .into_owned();
        let mut opts = base_options.clone();
        if direction == "to-apple" {
            if let Some(&cover_idx) = cover_selections.get(&norm_source) {
                opts.insert("cover_candidate_index".to_string(), json!(cover_idx));
            }
        }
        if let Some(manual) = manual_covers.get(&norm_source) {
            opts.insert("manual_cover".to_string(), manual.clone());
        }
        let mut item = Map::new();
        item.insert("direction".to_string(), json!(direction));
        item.insert("options".to_string(), Value::Object(opts));
        if let Some(origin) = origins_by_source.get(&norm_source) {
            item.insert(
                "origin".to_string(),
                json!({
                    "asset_id": origin.asset_id,
                    "version": origin.version,
                    "edited": origin.edited,
                }),
            );
        } else {
            item.insert("source_path".to_string(), json!(source));
        }
        keyed.push((index, Value::Object(item)));
    }
    let key_inputs: Vec<Value> = keyed.iter().map(|(_, v)| v.clone()).collect();
    let key_values = compute_keys(&key_inputs)?;
    let key_by_index: HashMap<usize, String> =
        keyed.into_iter().map(|(i, _)| i).zip(key_values).collect();

    // Compute batch outcome result files & candidates in one call.
    let cover_sources: Vec<String> = entries
        .iter()
        .filter_map(|e| e["source"].as_str())
        .filter(|s| {
            direction == "to-apple"
                && cover_selections.contains_key(
                    &paths::normalized(Path::new(s))
                        .to_string_lossy()
                        .into_owned(),
                )
        })
        .map(str::to_string)
        .collect();
    let outcome_reply = batch_outcome::request(&json!({
        "files": report_data["files"],
        "counts": req["counts"],
        "cancelled": req["cancelled"].as_bool().unwrap_or(false),
        "output_mode": output_mode,
        "cover_sources": cover_sources,
    }));
    let outcome_items = outcome_reply["items"]
        .as_array()
        .ok_or_else(|| Error::new("Rust engine: invalid batch outcome"))?;
    if outcome_items.len() != entries.len() {
        return failure("Rust engine: invalid batch outcome");
    }

    let mut burst_outputs = HashSet::new();
    let mut delivered: Vec<DeliveredFile> = Vec::new();

    for (index, entry) in entries.iter().enumerate() {
        let status = entry["status"].as_str().unwrap_or("");
        if !matches!(status, "converted" | "resumed") {
            continue;
        }
        let (Some(source), Some(out_path)) = (entry["source"].as_str(), entry["output"].as_str())
        else {
            continue;
        };
        let input = Path::new(source);
        let folder = Path::new(out_path);
        let verification_val = entry.get("verification").filter(|v| !v.is_null());
        let verification_b64 = match verification_val {
            Some(v) => {
                let bytes = canonical_compact_json(v)?;
                Some(base64::engine::general_purpose::STANDARD.encode(bytes))
            }
            None => None,
        };

        if let Some(burst_val) = entry.get("burst").filter(|v| v.is_object()) {
            if !burst_outputs.insert((out_path, entry["verification"]["flat_namespace"].as_str())) {
                continue;
            }
            let verified_manifest = verify_output(folder, verification_val)?;
            let burst: DeliveredBurst = serde_json::from_value(burst_val.clone())
                .map_err(|e| Error::new(format!("连拍交付记录无效：{e}")))?;
            let resources: Vec<String> = burst
                .members
                .iter()
                .map(|m| folder.join(&m.file).to_string_lossy().into_owned())
                .collect();
            let mut verified_paths: Vec<PathBuf> = entry["output_files"]
                .as_object()
                .map(|m| {
                    m.values()
                        .filter_map(Value::as_str)
                        .map(|n| folder.join(n))
                        .collect()
                })
                .unwrap_or_default();
            let manifest = if let Some(namespace) = verified_manifest["flat_namespace"].as_str() {
                let name = super::folder_export::name(namespace, output::MANIFEST);
                (verified_manifest["data_file"] == name).then(|| folder.join(name))
            } else {
                Some(folder.join(output::MANIFEST))
            };
            if let Some(manifest) = manifest.filter(|path| path.is_file()) {
                verified_paths.push(manifest);
            }
            let identity_val = json!({
                "identity": burst_val.get("identity").filter(|v| !v.is_null()).unwrap_or(burst_val),
                "implementation": verified_manifest.get("implementation").cloned().unwrap_or_else(|| json!("")),
                "outputs": verified_manifest.get("output_sha256").cloned().unwrap_or_else(|| json!({})),
            });
            let identity_bytes = canonical_compact_json(&identity_val)?;
            let mut hashes = BTreeMap::new();
            for p in verified_paths {
                hashes.insert(p.to_string_lossy().into_owned(), hash_file(&p)?);
            }
            delivered.push(DeliveredFile {
                source: source.to_string(),
                folder: out_path.to_string(),
                files: resources,
                key: crate::sha256_hex(&identity_bytes),
                origin: None,
                hashes,
                standalone_hdr: None,
                unchanged: false,
                burst: Some(burst),
                verification: verification_b64,
                extra: BTreeMap::new(),
            });
            continue;
        }

        let static_photo = entry["output_files"]
            .as_object()
            .and_then(|m| m.get("static"))
            .and_then(Value::as_str);

        let files: Vec<PathBuf> = if let Some(photo) = static_photo {
            verify_output(folder, verification_val)?;
            vec![folder.join(photo)]
        } else if exports_android {
            let ext = if direction == "to-android" && container == "heic" {
                "heic"
            } else {
                "jpg"
            };
            let stem = input
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let name = entry["output_files"]["motionphoto"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{stem}.MP.{ext}"));
            vec![folder.join(name)]
        } else {
            if export_mode == "auxiliary-only" {
                continue;
            }
            let names = outcome_items[index]["files"].as_object();
            let still = names.and_then(|m| m.get("still")).and_then(Value::as_str);
            let movie = names.and_then(|m| m.get("video")).and_then(Value::as_str);
            let (Some(still), Some(movie)) = (still, movie) else {
                return failure("缺少实况照片输出信息");
            };
            vec![folder.join(still), folder.join(movie)]
        };

        if !files.iter().all(|f| f.exists()) {
            let name = input
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| source.to_string());
            return failure(format!("转换输出不完整，未交付：{name}"));
        }

        let norm_source = paths::normalized(input).to_string_lossy().into_owned();
        let origin = origins_by_source.get(&norm_source).cloned();
        let Some(base_key) = key_by_index.get(&index).cloned() else {
            return failure("交付记录标识无效");
        };

        let mut verified_files = files.clone();
        if manual_covers.contains_key(&norm_source) {
            verify_output(folder, verification_val)?;
            if let Some(out_files) = entry["output_files"].as_object() {
                for (k, v) in out_files {
                    if k.starts_with("legacy_") {
                        if let Some(name) = v.as_str() {
                            verified_files.push(folder.join(name));
                        }
                    }
                }
            }
            if verification_val.is_none_or(|v| v["archives_omitted"] != true) {
                verified_files.push(folder.join("manifest.json"));
            }
        }

        let mut hashes = BTreeMap::new();
        for p in &verified_files {
            hashes.insert(p.to_string_lossy().into_owned(), hash_file(p)?);
        }
        delivered.push(DeliveredFile {
            source: source.to_string(),
            folder: out_path.to_string(),
            files: files
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            key: base_key.clone(),
            origin: origin.clone(),
            hashes,
            standalone_hdr: Some(static_photo.is_some()),
            unchanged: false,
            burst: None,
            verification: verification_b64.clone(),
            extra: BTreeMap::new(),
        });

        if direction == "to-apple" && export_mode == "livephoto+candidates" {
            if let Some(candidates) = outcome_items[index]["candidates"].as_array() {
                for candidate in candidates {
                    let (Some(role), Some(photo)) =
                        (candidate["role"].as_str(), candidate["photo"].as_str())
                    else {
                        continue;
                    };
                    let mut resources = vec![folder.join(photo)];
                    if let Some(video) = candidate["video"].as_str() {
                        resources.push(folder.join(video));
                    }
                    let mut cand_hashes = BTreeMap::new();
                    for p in &resources {
                        cand_hashes.insert(p.to_string_lossy().into_owned(), hash_file(p)?);
                    }
                    let cand_key = crate::sha256_hex(format!("{base_key}|{role}").as_bytes());
                    delivered.push(DeliveredFile {
                        source: source.to_string(),
                        folder: out_path.to_string(),
                        files: resources
                            .iter()
                            .map(|p| p.to_string_lossy().into_owned())
                            .collect(),
                        key: cand_key,
                        origin: origin.clone(),
                        hashes: cand_hashes,
                        standalone_hdr: None,
                        unchanged: false,
                        burst: None,
                        verification: verification_b64.clone(),
                        extra: BTreeMap::new(),
                    });
                }
            }
        }
    }

    Ok(delivered)
}

fn require_str<'a>(req: &'a Value, key: &str) -> Result<&'a str> {
    req[key]
        .as_str()
        .ok_or_else(|| Error::new(format!("Missing {key}")))
}

/// Dispatches JSON requests for the delivery store (used by `ms_delivery_store_call`
/// and engine `mode: "delivery-store"`).
pub fn handle_request(token: &StopToken, req: &Value) -> Result<Value> {
    let action = require_str(req, "action")?;
    match action {
        "task-view" => {
            let task: DeliveryTask = serde_json::from_value(req["task"].clone())
                .map_err(|e| Error::new(format!("任务记录无效：{e}")))?;
            Ok(task.view_json())
        }
        "verify-file" => {
            let file: DeliveredFile = serde_json::from_value(req["file"].clone())
                .map_err(|e| Error::new(format!("交付文件记录无效：{e}")))?;
            file.verify()?;
            Ok(json!({ "ok": true }))
        }
        "save-task" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let task: DeliveryTask = serde_json::from_value(req["task"].clone())
                .map_err(|e| Error::new(format!("任务记录无效：{e}")))?;
            store.save_task(&task)?;
            Ok(json!({ "ok": true }))
        }
        "tasks" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let tasks = store.tasks();
            Ok(json!({ "tasks": tasks }))
        }
        "task-summary" => {
            let task: DeliveryTask = serde_json::from_value(req["task"].clone())
                .map_err(|e| Error::new(format!("任务记录无效：{e}")))?;
            Ok(json!({"summary": TaskSummary::from(&task)}))
        }
        "task-summaries" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            Ok(json!({"tasks": store.task_summaries()}))
        }
        "task" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            Ok(json!({"task": store.task(require_str(req, "task_id")?)?}))
        }
        "validate-imports" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            store.validate_imports()?;
            Ok(json!({ "ok": true }))
        }
        "records" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let records = store.records();
            Ok(json!({ "records": records }))
        }
        "record" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let key = require_str(req, "key")?;
            let record = store.record(key)?;
            Ok(json!({ "record": record }))
        }
        "records-for-keys" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let keys: Vec<String> = serde_json::from_value(req["keys"].clone())
                .map_err(|_| Error::new("invalid record keys"))?;
            let records = store.records_for_keys(&keys)?;
            Ok(json!({ "records": records }))
        }
        "compact-imports" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            store.compact_imports()?;
            Ok(json!({ "ok": true }))
        }
        "claim-import" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let record = serde_json::from_value(req["record"].clone())
                .map_err(|e| Error::new(format!("图库去重记录无效：{e}")))?;
            store.claim_import(record)?;
            Ok(json!({"ok":true}))
        }
        "save-record" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let record: LibraryImportRecord = serde_json::from_value(req["record"].clone())
                .map_err(|e| Error::new(format!("图库去重记录无效：{e}")))?;
            store.save_record(&record)?;
            Ok(json!({ "ok": true }))
        }
        "save-records-batch" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let records: Vec<LibraryImportRecord> = serde_json::from_value(req["records"].clone())
                .map_err(|e| Error::new(format!("图库去重记录无效：{e}")))?;
            store.save_records_batch(&records)?;
            Ok(json!({ "ok": true }))
        }
        "generated-asset-ids" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let ids: Vec<String> = store.generated_asset_ids().into_iter().collect();
            Ok(json!({ "ids": ids }))
        }
        "queue-inspections" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let scope = require_str(req, "scope")?;
            let versions = serde_json::from_value(req["versions"].clone())
                .map_err(|_| Error::new("invalid inspection versions"))?;
            store.queue_inspections(scope, versions)?;
            Ok(json!({ "ok": true }))
        }
        "pending-inspections" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let scope = require_str(req, "scope")?;
            let state_lock = state_for_root(&store.root);
            let _guard = state_lock.lock().unwrap_or_else(|p| p.into_inner());
            let ids: Vec<_> = store
                .load_pending()?
                .remove(scope)
                .unwrap_or_default()
                .into_keys()
                .collect();
            Ok(json!({ "ids": ids }))
        }
        "inspection-versions" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let scope = require_str(req, "scope")?;
            let ids: Vec<String> = serde_json::from_value(req["ids"].clone())
                .map_err(|_| Error::new("invalid inspection ids"))?;
            let history = store.inspection_history().unwrap_or_default();
            let mut versions = BTreeMap::new();
            for id in ids {
                if let Some(version) = history.get(&format!("{scope}|{id}")) {
                    versions.insert(id, version);
                }
            }
            Ok(json!({ "versions": versions }))
        }
        "inspection-version" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let id = require_str(req, "id")?;
            let scope = require_str(req, "scope")?;
            Ok(json!({ "version": store.inspection_version(id, scope) }))
        }
        "inspected" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let id = require_str(req, "id")?;
            let version = require_str(req, "version")?;
            let scope = require_str(req, "scope")?;
            store.mark_inspected(id, version, scope)?;
            Ok(json!({ "ok": true }))
        }
        "inspected-batch" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let scope = require_str(req, "scope")?;
            let entries: Vec<(String, String)> = req["entries"]
                .as_array()
                .ok_or_else(|| Error::new("Missing entries"))?
                .iter()
                .map(|entry| {
                    let id = require_str(entry, "id")?.to_string();
                    let version = require_str(entry, "version")?.to_string();
                    Ok((id, version))
                })
                .collect::<Result<Vec<_>>>()?;
            store.record_inspected_batch(&entries, scope)?;
            Ok(json!({ "ok": true }))
        }
        "remove-task" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let task_id = require_str(req, "task_id")?;
            let active: HashSet<String> = req["active"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            store.remove_task(task_id, &active)?;
            Ok(json!({ "ok": true }))
        }
        "keys" => {
            let Some(items) = req["items"].as_array() else {
                return failure("delivery keys: items missing");
            };
            let keys = compute_keys(items)?;
            Ok(json!({ "keys": keys }))
        }
        "collect" => {
            let results = collect(req)?;
            Ok(json!({ "results": results }))
        }
        "stage-share" => {
            let store = DeliveryStore::new(require_str(req, "root")?);
            let mut task: DeliveryTask = serde_json::from_value(req["task"].clone())
                .map_err(|e| Error::new(format!("任务记录无效：{e}")))?;
            let scratch = req["scratch_root"].as_str().map(Path::new);
            if let Some(path) = scratch {
                if !path.is_absolute()
                    || paths::normalized(path).starts_with(paths::normalized(store.root()))
                {
                    return failure("共享暂存目录无效");
                }
            }
            let files = store.stage_share_at(&mut task, token, scratch)?;
            Ok(json!({ "files": files, "task": task }))
        }
        _ => failure(format!("未知交付存储操作：{action}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "momentstays-delivery-store-{tag}-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn sample_task(output: &str, direction: &str) -> DeliveryTask {
        DeliveryTask {
            id: uuid(),
            created: 700_000_000.0,
            settings: json!({
                "direction": direction,
                "destination": "folder",
                "vendor": "google",
                "container": "jpeg",
                "exportMode": "livephoto"
            }),
            output: output.to_string(),
            results: vec![],
            share_files: vec![],
            share_state: DEFAULT_SHARE_STATE.to_string(),
            import_summary: String::new(),
            cancelled: false,
            record_history: None,
            processing_counts: None,
            original_export: None,
            result_export: None,
            original_staging: None,
            original_results: Vec::new(),
            preparation_error: None,
            library_original_report: None,
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn summaries_follow_legacy_replacement_updates_and_removal() {
        let root = temp_root("task-summary");
        let store = DeliveryStore::new(&root);
        assert!(store.task_summaries().is_empty());
        assert!(!root.exists());
        let mut task = sample_task("/old", "to-android");
        task.preparation_error = Some("Keep this detail for retry".into());
        let folder = store.task_folder(&task.id);
        let path = folder.join("task.json");
        let summary_path = folder.join("task-summary.json");
        crate::engine::write_json_compact(&task, &path).unwrap();

        assert_eq!(store.task_summaries(), vec![TaskSummary::from(&task)]);
        assert_eq!(store.task(&task.id).unwrap().unwrap(), task);
        if cfg!(unix) {
            let sidecar = std::fs::read_to_string(&summary_path).unwrap();
            assert!(!sidecar.contains("Keep this detail for retry"));
            assert_eq!(store.task_summaries(), vec![TaskSummary::from(&task)]);
        }
        task.output = "/new".into();
        // Emulate an older client replacing the detail without updating the summary.
        crate::engine::write_json_compact(&task, &path).unwrap();
        assert_eq!(store.task_summaries()[0].output, "/new");
        std::fs::write(&summary_path, b"broken cache").unwrap();
        assert_eq!(store.task_summaries()[0].output, "/new");

        task.share_state = "Retried".into();
        store.save_task(&task).unwrap();
        assert_eq!(
            store.task(&task.id).unwrap().unwrap().share_state,
            "Retried"
        );
        assert!(store.task("../task").is_err());
        store.remove_task(&task.id, &HashSet::new()).unwrap();
        assert!(store.task_summaries().is_empty());
        assert!(store.task(&task.id).unwrap().is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn pending_inspection_survives_reopen_and_is_cleared_for_matching_version_only() {
        let temp = crate::engine::output::WorkDir::new().unwrap();
        let store = DeliveryStore::new(temp.path());
        let scope = "library";
        store
            .queue_inspections(scope, BTreeMap::from([("asset".into(), "updated".into())]))
            .unwrap();
        store
            .record_inspected_batch(&[("asset", "old")], scope)
            .unwrap();

        let reopened = DeliveryStore::new(temp.path());
        assert_eq!(reopened.load_pending().unwrap()[scope]["asset"], "updated");
        reopened
            .record_inspected_batch(&[("asset", "updated")], scope)
            .unwrap();
        assert!(reopened.load_pending().unwrap().is_empty());
        assert_eq!(
            reopened.inspection_version("asset", scope).as_deref(),
            Some("updated")
        );
    }

    #[test]
    fn reading_empty_store_does_not_create_files() {
        let root = temp_root("empty");
        let store = DeliveryStore::new(&root);
        assert!(store.tasks().is_empty());
        assert!(store.records().is_empty());
        assert!(store.generated_asset_ids().is_empty());
        assert_eq!(store.inspection_version("a", "scope"), None);
        assert!(!root.exists());
    }

    #[test]
    fn task_persistence_roundtrip_ordering_and_legacy_json() {
        let root = temp_root("roundtrip");
        let _cleanup = TempDirGuard(root.clone());
        let store = DeliveryStore::new(&root);

        let mut older = sample_task("/out/old", "to-apple");
        older.created = 100.0;
        let mut newer = sample_task("/out/new", "to-android");
        newer.created = 200.0;
        newer.processing_counts = Some(BTreeMap::from([
            ("converted".to_string(), 3),
            ("copied".to_string(), 1),
            ("resumed".to_string(), 2),
            ("skipped".to_string(), 4),
            ("failed".to_string(), 5),
        ]));

        store.save_task(&older).unwrap();
        store.save_task(&newer).unwrap();

        let listed = store.tasks();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, newer.id);
        assert_eq!(listed[1].id, older.id);
        assert_eq!(
            listed[0].processing_summary(),
            "转换 3 · 原样输出 1 · 已有 2 · 跳过 4 · 失败 5"
        );

        // Legacy task.json missing optional fields and containing an unknown field.
        let legacy_id = uuid();
        let legacy_dir = store.task_folder(&legacy_id);
        std::fs::create_dir_all(&legacy_dir).unwrap();
        let legacy_json = json!({
            "id": legacy_id,
            "created": 300.0,
            "settings": { "direction": "to-apple" },
            "output": "/legacy",
            "results": [{
                "source": "/src/a.jpg",
                "folder": "/legacy",
                "files": ["/legacy/a.jpg", "/legacy/a.mov"],
                "key": "k1"
            }],
            "legacyExtraField": "keep-me"
        });
        std::fs::write(
            legacy_dir.join("task.json"),
            serde_json::to_vec_pretty(&legacy_json).unwrap(),
        )
        .unwrap();

        let listed = store.tasks();
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].id, legacy_id);
        assert_eq!(listed[0].share_state, DEFAULT_SHARE_STATE);
        assert!(listed[0].original_export.is_none());
        assert!(listed[0].processing_counts.is_none());
        assert_eq!(listed[0].result_summary(), "1 张");
        assert!(listed[0].has_record());
        assert!(!listed[0].can_share());
        assert_eq!(
            listed[0].extra.get("legacyExtraField"),
            Some(&json!("keep-me"))
        );

        // Mismatched folder name vs task.id is ignored.
        let mismatch_dir = store.task_folder(&uuid());
        std::fs::create_dir_all(&mismatch_dir).unwrap();
        std::fs::write(
            mismatch_dir.join("task.json"),
            serde_json::to_vec(&older).unwrap(),
        )
        .unwrap();
        assert_eq!(store.tasks().len(), 3);
    }

    #[test]
    fn invalid_task_id_and_active_cleanup_boundaries() {
        let root = temp_root("cleanup");
        let _cleanup = TempDirGuard(root.clone());
        let store = DeliveryStore::new(&root);

        let mut bad = sample_task("/out", "to-apple");
        bad.id = "../escape".to_string();
        assert!(store.save_task(&bad).is_err());
        assert!(store.remove_task("../escape", &HashSet::new()).is_err());

        let user_out = root.join("user-output");
        std::fs::create_dir_all(&user_out).unwrap();
        let user_file = user_out.join("keep.jpg");
        std::fs::write(&user_file, b"important-user-data").unwrap();

        let task = sample_task(&user_out.to_string_lossy(), "to-apple");
        store.save_task(&task).unwrap();
        assert!(store.task_folder(&task.id).exists());

        // Active task cannot be removed.
        let active = HashSet::from([task.id.clone()]);
        assert!(store.remove_task(&task.id, &active).is_err());
        assert!(store.task_folder(&task.id).exists());

        // Inactive task cache is removed while user output stays untouched.
        store.remove_task(&task.id, &HashSet::new()).unwrap();
        assert!(!store.task_folder(&task.id).exists());
        assert!(user_file.exists());
    }

    #[test]
    fn import_ledger_corrupt_protection_and_state_machine() {
        let root = temp_root("imports");
        let _cleanup = TempDirGuard(root.clone());
        let store = DeliveryStore::new(&root);

        let mut rec = LibraryImportRecord::pending("key-1");
        store.save_record(&rec).unwrap();
        assert!(store.generated_asset_ids().is_empty());

        rec.asset_id = Some("asset-1".to_string());
        rec.state = IMPORT_STATE_SUBMITTING.to_string();
        store.save_record(&rec).unwrap();
        assert!(store.generated_asset_ids().contains("asset-1"));

        rec.asset_id = Some("asset-2".to_string());
        rec.album_id = Some("album-1".to_string());
        rec.state = IMPORT_STATE_COMPLETED.to_string();
        store.save_record(&rec).unwrap();
        assert_eq!(store.records()["key-1"].state, IMPORT_STATE_COMPLETED);
        assert_eq!(
            store.records()["key-1"].album_id.as_deref(),
            Some("album-1")
        );

        // Batch record save persists multiple records atomically.
        let mut rec_b = LibraryImportRecord::pending("key-b");
        rec_b.asset_id = Some("asset-b".to_string());
        rec_b.album_id = Some("album-1".to_string());
        rec_b.state = IMPORT_STATE_COMPLETED.to_string();
        let mut rec_c = LibraryImportRecord::pending("key-c");
        rec_c.asset_id = Some("asset-c".to_string());
        rec_c.album_id = Some("album-1".to_string());
        rec_c.state = IMPORT_STATE_COMPLETED.to_string();
        store.save_records_batch(&[]).unwrap();
        store.save_records_batch(&[rec_b, rec_c]).unwrap();
        let all_records = store.records();
        assert_eq!(all_records["key-b"].state, IMPORT_STATE_COMPLETED);
        assert_eq!(all_records["key-c"].state, IMPORT_STATE_COMPLETED);
        assert_eq!(all_records["key-1"].state, IMPORT_STATE_COMPLETED);

        // Inspection scope isolation.
        store.mark_inspected("src-1", "v1", "album-a").unwrap();
        assert_eq!(
            store.inspection_version("src-1", "album-a").as_deref(),
            Some("v1")
        );
        assert_eq!(store.inspection_version("src-1", "album-b"), None);

        // Batch inspected writes persist atomically and preserve existing entries.
        store
            .record_inspected_batch::<&str, &str>(&[], "album-a")
            .unwrap();
        store
            .record_inspected_batch(
                &[("src-2", "v2"), ("src-3", "v3"), ("src-1", "v1b")],
                "album-a",
            )
            .unwrap();
        assert_eq!(
            store.inspection_version("src-1", "album-a").as_deref(),
            Some("v1b")
        );
        assert_eq!(
            store.inspection_version("src-2", "album-a").as_deref(),
            Some("v2")
        );
        assert_eq!(
            store.inspection_version("src-3", "album-a").as_deref(),
            Some("v3")
        );
        assert_eq!(store.inspection_version("src-2", "album-b"), None);

        // JSON request dispatch for inspected-batch.
        let token = StopToken::new();
        handle_request(
            &token,
            &json!({
                "action": "inspected-batch",
                "root": root.to_string_lossy(),
                "scope": "album-b",
                "entries": [
                    { "id": "src-4", "version": "v4" },
                    { "id": "src-5", "version": "v5" }
                ]
            }),
        )
        .unwrap();
        assert_eq!(
            store.inspection_version("src-4", "album-b").as_deref(),
            Some("v4")
        );
        assert_eq!(
            store.inspection_version("src-5", "album-b").as_deref(),
            Some("v5")
        );

        // Corrupt imports.json must stop writes rather than resetting dedup.
        std::fs::write(root.join("imports.json"), b"not-valid-json").unwrap();
        assert!(store.validate_imports().is_err());
        assert!(store
            .save_record(&LibraryImportRecord::pending("key-2"))
            .is_err());
    }

    #[test]
    fn stage_share_collisions_retry_cancellation_and_tamper_detection() {
        let root = temp_root("share");
        let _cleanup = TempDirGuard(root.clone());
        let store = DeliveryStore::new(root.join("history"));

        let out = root.join("user-output");
        let mut results = Vec::new();
        for idx in 0..2u8 {
            let folder = out.join(idx.to_string());
            std::fs::create_dir_all(&folder).unwrap();
            let photo = folder.join("same.MP.jpg");
            std::fs::write(&photo, [idx, 2, 3]).unwrap();
            let photo_str = photo.to_string_lossy().into_owned();
            let digest = hash_file(&photo).unwrap();
            results.push(DeliveredFile {
                source: photo_str.clone(),
                folder: folder.to_string_lossy().into_owned(),
                files: vec![photo_str.clone()],
                key: idx.to_string(),
                origin: None,
                hashes: BTreeMap::from([(photo_str, digest)]),
                standalone_hdr: None,
                unchanged: false,
                burst: None,
                verification: None,
                extra: BTreeMap::new(),
            });
        }

        let mut task = sample_task(&out.to_string_lossy(), "to-android");
        task.results = results;
        assert!(task.can_share());

        let token = StopToken::new();
        let staged = store.stage_share(&mut task, &token).unwrap();
        let names: Vec<String> = staged
            .iter()
            .map(|p| {
                Path::new(p)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["same.MP.jpg", "same (2).MP.jpg"]);
        assert_eq!(task.share_files, staged);
        assert_eq!(store.tasks()[0].share_files, staged);

        // Cancelled token refuses to proceed.
        let cancelled = StopToken::new();
        cancelled.cancel();
        assert!(store.stage_share(&mut task, &cancelled).is_err());

        // Retry succeeds and reuses verified cache.
        let retried = store.stage_share(&mut task, &token).unwrap();
        assert_eq!(retried, staged);

        // Tampered cached copy is rejected.
        let orig_bytes = std::fs::read(&staged[0]).unwrap();
        std::fs::write(&staged[0], b"corrupt").unwrap();
        assert!(store.stage_share(&mut task, &token).is_err());
        std::fs::write(&staged[0], orig_bytes).unwrap();
        assert!(store.stage_share(&mut task, &token).is_ok());

        // Tampered source output is rejected by DeliveredFile::verify.
        let src_path = Path::new(&task.results[0].files[0]);
        std::fs::write(src_path, b"mutated").unwrap();
        assert!(task.results[0].verify().is_err());
    }

    #[test]
    fn compute_keys_hashes_source_path_and_preserves_origin_stability() {
        let root = temp_root("keys");
        let _cleanup = TempDirGuard(root.clone());
        std::fs::create_dir_all(&root).unwrap();
        let p1 = root.join("a.jpg");
        let p2 = root.join("b.jpg");
        std::fs::write(&p1, b"photo-one").unwrap();
        std::fs::write(&p2, b"photo-two").unwrap();

        let keys = compute_keys(&[
            json!({
                "direction": "to-apple",
                "options": { "output_mode": "livephoto" },
                "source_path": p1.to_string_lossy(),
            }),
            json!({
                "direction": "to-apple",
                "options": { "output_mode": "livephoto" },
                "source_sha256": crate::sha256_hex(b"photo-one"),
            }),
            json!({
                "direction": "to-apple",
                "options": { "output_mode": "livephoto" },
                "origin": { "asset_id": "A1", "version": "v1", "edited": false },
                "source_path": p1.to_string_lossy(),
            }),
            json!({
                "direction": "to-apple",
                "options": { "output_mode": "livephoto" },
                "origin": { "asset_id": "A1", "version": "v1", "edited": false },
                "source_path": p2.to_string_lossy(),
            }),
        ])
        .unwrap();
        assert_eq!(keys[0], keys[1]);
        assert_eq!(keys[2], keys[3]);
        assert_ne!(keys[0], keys[2]);
    }

    #[test]
    fn wal_replay_compaction_idempotency_and_external_modification_detection() {
        let root = temp_root("wal");
        let _cleanup = TempDirGuard(root.clone());
        let store = DeliveryStore::new(&root);

        // Seed a legacy pretty-printed imports.json on disk.
        std::fs::create_dir_all(&root).unwrap();
        let legacy = BTreeMap::from([(
            "legacy-key".to_string(),
            LibraryImportRecord {
                key: "legacy-key".to_string(),
                asset_id: Some("legacy-asset".to_string()),
                album_id: Some("album-0".to_string()),
                state: IMPORT_STATE_COMPLETED.to_string(),
                message: String::new(),
                asset_ids: None,
                burst_identifier: None,
                representative_asset_id: None,
                extra: BTreeMap::new(),
            },
        )]);
        std::fs::write(
            root.join("imports.json"),
            serde_json::to_vec_pretty(&legacy).unwrap(),
        )
        .unwrap();

        // Claim and update via WAL (below compaction threshold -> WAL file exists).
        let mut rec = LibraryImportRecord::pending("wal-key-1");
        rec.asset_id = Some("asset-wal-1".to_string());
        rec.state = IMPORT_STATE_SUBMITTING.to_string();
        store.claim_import(rec.clone()).unwrap();
        // Competing claim on the same key must fail.
        assert!(store.claim_import(rec.clone()).is_err());
        assert!(root.join("imports.wal.jsonl").exists());

        rec.state = IMPORT_STATE_CREATED.to_string();
        store.save_record(&rec).unwrap();

        // Simulate a cold restart by clearing the in-memory cache for this root.
        {
            let lock = state_for_root(&root);
            lock.lock().unwrap().imports = None;
        }
        assert_eq!(
            store
                .record("legacy-key")
                .unwrap()
                .unwrap()
                .asset_id
                .as_deref(),
            Some("legacy-asset")
        );
        assert_eq!(
            store.record("wal-key-1").unwrap().unwrap().state,
            IMPORT_STATE_CREATED
        );

        // Simulate crash mid-append: a truncated trailing line without newline is tolerated.
        {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(root.join("imports.wal.jsonl"))
                .unwrap();
            f.write_all(b"{\"key\":\"partial-crash").unwrap();
        }
        let fetched = store
            .records_for_keys(&["legacy-key".to_string(), "wal-key-1".to_string()])
            .unwrap();
        assert_eq!(fetched.len(), 2);
        assert_eq!(fetched["wal-key-1"].state, IMPORT_STATE_CREATED);

        // Explicit compaction writes compact imports.json and removes WAL.
        store.compact_imports().unwrap();
        assert!(!root.join("imports.wal.jsonl").exists());
        assert!(root.join("imports.json").exists());
        // Calling compact_imports again is idempotent.
        store.compact_imports().unwrap();

        // Threshold auto-compaction: writing >= WAL_COMPACT_THRESHOLD entries compacts automatically.
        let batch: Vec<LibraryImportRecord> = (0..WAL_COMPACT_THRESHOLD)
            .map(|i| {
                let mut r = LibraryImportRecord::pending(format!("auto-{i}"));
                r.asset_id = Some(format!("aid-{i}"));
                r.state = IMPORT_STATE_COMPLETED.to_string();
                r
            })
            .collect();
        store.save_records_batch(&batch).unwrap();
        assert!(!root.join("imports.wal.jsonl").exists());
        assert_eq!(store.records().len(), WAL_COMPACT_THRESHOLD + 2);

        // External valid modification to imports.json invalidates the in-memory index.
        let mut ext = store.records();
        let mut ext_rec = LibraryImportRecord::pending("external-key");
        ext_rec.state = IMPORT_STATE_COMPLETED.to_string();
        ext.insert("external-key".to_string(), ext_rec);
        std::fs::write(root.join("imports.json"), serde_json::to_vec(&ext).unwrap()).unwrap();
        assert_eq!(
            store.record("external-key").unwrap().unwrap().state,
            IMPORT_STATE_COMPLETED
        );
    }
}
