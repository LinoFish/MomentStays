//! Bridge to `momentstays-core`: the same JSON request layer, stateful
//! `WorkspaceSession`, `InspectionCache`, and decision helpers the macOS app
//! uses. Calls block; the UI runs heavy work on a worker thread
//! (`gio::spawn_blocking`).

use crate::model::summary::ProgressSnapshot;
use momentstays_core::engine::batch::Progress;
use momentstays_core::engine::decisions::batch_outcome;
use momentstays_core::engine::decisions::selection::{self, Url};
use momentstays_core::engine::export::OriginalExportJob;
use momentstays_core::engine::inspection_cache::InspectionCache;
use momentstays_core::engine::request::{handle, row_json, Events, ExportPhase};
use momentstays_core::engine::scanrow::ScanRow;
use momentstays_core::engine::workspace_state::{self, WorkspaceSession};
use momentstays_core::engine::StopToken;
use momentstays_core::platform::SystemNative;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Progress shared between the worker thread and the UI, which polls it.
#[derive(Default)]
pub struct SharedProgress {
    status: Mutex<ProgressSnapshot>,
    scan_preview: Mutex<Option<Vec<Value>>>,
}

impl SharedProgress {
    pub fn snapshot(&self) -> ProgressSnapshot {
        self.status
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
    pub fn take_scan_preview(&self) -> Option<Vec<Value>> {
        self.scan_preview
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }

    fn set(&self, p: &Progress, phase: Option<ExportPhase>) {
        let mut s = self.status.lock().unwrap_or_else(|p| p.into_inner());
        s.done = p.index;
        s.total = p.total;
        if s.export_phase != phase || !p.relative.is_empty() {
            s.current.clone_from(&p.relative);
        }
        s.export_phase = phase;
    }
}

struct Host(Arc<SharedProgress>);
impl Events for Host {
    fn progress(&self, p: &Progress) {
        self.0.set(p, None);
    }

    fn export_progress(&self, phase: ExportPhase, p: &Progress) {
        self.0.set(p, Some(phase));
    }
}

struct ScanEvents {
    progress: Arc<SharedProgress>,
    preview_sent: std::sync::atomic::AtomicBool,
}

impl Events for ScanEvents {
    fn progress(&self, p: &Progress) {
        self.progress.set(p, None);
    }

    fn rows_ready(&self, rows: &[ScanRow]) {
        if !self
            .preview_sent
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            let preview = rows.iter().map(annotated_row).collect();
            *self
                .progress
                .scan_preview
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Some(preview);
        }
    }
}

fn annotated_row(row: &ScanRow) -> Value {
    let mut value = row_json(row);
    momentstays_core::messages::annotate(&mut value);
    value
}

/// Run one core request (blocking). The reply carries the message codes of
/// its texts (`"messages": true`); errors are shown in the UI language.
pub fn run(
    req: &Value,
    progress: Arc<SharedProgress>,
    token: Arc<StopToken>,
) -> Result<Value, String> {
    let mut req = req.clone();
    if let Some(map) = req.as_object_mut() {
        map.insert("messages".into(), Value::Bool(true));
    }
    handle(&SystemNative, &Host(progress), &token, &req)
        .map_err(|e| crate::i18n::core_error(&e.to_string()))
}

/// Run the approved originals export with the same progress and localization as conversion.
pub fn export_originals(
    job: OriginalExportJob,
    batch: Option<&Value>,
    progress: Arc<SharedProgress>,
    token: &StopToken,
) -> Result<Value, String> {
    let mut reply = job
        .run(&SystemNative, &Host(progress), token, batch)
        .map_err(|error| crate::i18n::core_error(&error.to_string()))?;
    momentstays_core::messages::annotate(&mut reply);
    Ok(reply)
}

/// Run one stateless workspace state-machine request (`engine::workspace_state`).
pub fn workspace_call(req: &Value) -> Result<Value, String> {
    let mut reply = workspace_state::handle_request(req)
        .map_err(|e| crate::i18n::core_error(&e.to_string()))?;
    momentstays_core::messages::annotate(&mut reply);
    Ok(reply)
}

/// Stateful workspace session wrapping `momentstays-core`'s `WorkspaceSession`.
pub struct WorkspaceEngine(WorkspaceSession);

impl Default for WorkspaceEngine {
    fn default() -> Self {
        Self(WorkspaceSession::new())
    }
}

impl WorkspaceEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn call(&self, req: &Value) -> Result<Value, String> {
        let mut reply = self
            .0
            .handle_request(req)
            .map_err(|e| crate::i18n::core_error(&e.to_string()))?;
        if req["op"].as_str() != Some("sync_items") {
            momentstays_core::messages::annotate(&mut reply);
        }
        Ok(reply)
    }
}

/// Incrementally scan `sources` for `direction` using the shared Rust
/// `InspectionCache`, which already fills `version`, `capture_time_missing`,
/// `private_hdr_supported`, and `private_hdr_reason`.
pub fn scan_cached(
    cache: &InspectionCache,
    sources: &[PathBuf],
    direction: &str,
    progress: Arc<SharedProgress>,
    token: Arc<StopToken>,
) -> Result<Vec<Value>, String> {
    let urls: Vec<Url> = sources
        .iter()
        .map(|p| Url::new(p.to_string_lossy().into_owned(), p.is_dir()))
        .collect();
    let (rows, _) = cache
        .scan_rows(
            &SystemNative,
            &ScanEvents {
                progress,
                preview_sent: Default::default(),
            },
            &token,
            &urls,
            direction,
            false,
        )
        .map_err(|e| crate::i18n::core_error(&e.to_string()))?;
    Ok(rows.iter().map(annotated_row).collect())
}

/// Validate that `output` does not conflict with any source file or folder.
pub fn validate_output(sources: &[PathBuf], output: &Path) -> Result<(), String> {
    let inputs: Vec<Value> = sources
        .iter()
        .map(|p| json!({"path": p.to_string_lossy(), "dir": p.is_dir()}))
        .collect();
    let req = json!({
        "inputs": inputs,
        "output": {"path": output.to_string_lossy(), "dir": true},
    });
    selection::validate_request(selection::system(), &req)
        .map(|_| ())
        .map_err(|e| crate::i18n::core_error(&e.to_string()))
}

/// Compute effective per-job overrides (macOS `CoreBatchOutcome.jobSettings`).
pub fn batch_job_settings(targets: &[(bool, bool, bool)]) -> Value {
    let req = json!({
        "targets": targets
            .iter()
            .map(|&(motion, burst, manual_midpoint)| json!({
                "motion": motion,
                "burst": burst,
                "manual_midpoint": manual_midpoint,
            }))
            .collect::<Vec<_>>(),
    });
    batch_outcome::job_settings_request(&req)
}

/// Compute the unified report outcome (macOS `CoreBatchOutcome.reply`).
pub fn batch_outcome_report(reply: &Value, output_mode: &str, cover_sources: &[String]) -> Value {
    let req = json!({
        "files": reply["report_data"]["files"],
        "counts": reply["counts"],
        "cancelled": reply["cancelled"],
        "output_mode": output_mode,
        "cover_sources": cover_sources,
    });
    let mut out = batch_outcome::request(&req);
    momentstays_core::messages::annotate(&mut out);
    out
}

/// Compute SHA-256 hex digest of a file using the core helper.
pub fn hash_file(path: &Path) -> Result<String, String> {
    momentstays_core::engine::hash_file(path).map_err(|e| crate::i18n::core_error(&e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::settings::Direction;

    #[test]
    fn scan_cached_empty_folder_returns_no_rows() {
        let dir = std::env::temp_dir().join(format!("ms-gnome-scan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("notes.txt"), b"not a photo").expect("write");
        let cache = InspectionCache::with_folder(dir.join("cache"));
        let rows = scan_cached(
            &cache,
            std::slice::from_ref(&dir),
            Direction::ToApple.engine(),
            Arc::default(),
            Arc::new(StopToken::new()),
        )
        .expect("scan");
        assert!(rows.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_cached_reports_jpeg_with_version_and_time_facts() {
        let dir = std::env::temp_dir().join(format!("ms-gnome-row-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("IMG_20240102_030405.jpg");
        std::fs::write(
            &file,
            [
                0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x01, 0x00, 0x01, 0x01, 0x01, 0x11,
                0x00, 0xFF, 0xD9,
            ],
        )
        .expect("write");
        let cache = InspectionCache::with_folder(dir.join("cache"));
        let rows = scan_cached(
            &cache,
            std::slice::from_ref(&dir),
            Direction::ToApple.engine(),
            Arc::default(),
            Arc::new(StopToken::new()),
        )
        .expect("scan");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["motion"], false);
        assert_eq!(rows[0]["capture_time_missing"], true);
        assert!(rows[0]["version"].is_object());
        assert!(rows[0]["source"]
            .as_str()
            .is_some_and(|s| s.ends_with("IMG_20240102_030405.jpg")));
        // Second call reuses the cached inspection.
        let before = cache.stats().source_read_count;
        let rows2 = scan_cached(
            &cache,
            std::slice::from_ref(&dir),
            Direction::ToApple.engine(),
            Arc::default(),
            Arc::new(StopToken::new()),
        )
        .expect("rescan");
        assert_eq!(rows2.len(), 1);
        assert_eq!(cache.stats().source_read_count, before);
        assert!(cache.stats().projection_hit_count >= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_output_rejects_output_inside_source() {
        let dir = std::env::temp_dir().join(format!("ms-gnome-val-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).expect("temp dir");
        assert!(validate_output(std::slice::from_ref(&dir), &dir.join("sub")).is_err());
        assert!(validate_output(std::slice::from_ref(&dir), &dir.with_extension("out")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_request_is_an_error() {
        let err = run(&json!({}), Arc::default(), Arc::new(StopToken::new()));
        assert!(err.is_err());
    }
}
