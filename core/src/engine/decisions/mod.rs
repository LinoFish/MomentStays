//! Platform-independent decisions that the Apple UI used to compute in
//! Swift, shared with the GNOME app (request modes in `request.rs`):
//!
//! * [`hdr_kind`]: stable codes for scan-row HDR labels (`hdr_kind`).
//! * [`filename_time`]: capture time from an original filename.
//! * [`track_info`]: per-track sample facts from MP4/MOV bytes.
//! * [`workspace`]: the per-item conversion blocking reason.
//! * [`queue`]: a queue item's initial state, convertibility and scope.
//! * [`live_selection`]: the still paired with a selected Live Photo movie.
//! * [`selection`]: the photos a selection of files and folders stands for,
//!   and whether an output folder may be used for it.
//! * [`settings`]: the conversion settings model (defaults, constraints
//!   between options, engine options, offered destinations).
//! * [`photo_time`]: second-stage capture-time planning (order, existing
//!   dates never overwritten, filename times in a zone, synthetic times).
//! * [`file_export`]: the file-export record (resume of frozen originals,
//!   one item per result folder, counts / report / state transitions,
//!   exported files) and the Photos import create-or-skip rule.
//! * [`inspection_cache`]: the scan-inspection cache's invalidation,
//!   eviction, reuse and hit rules.
//! * [`batch_outcome`]: what a finished batch's report rows mean (category,
//!   unchanged copies, counts, summary, result files) and a job's settings.
//! * [`scheduling`]: a batch's worker count, memory budget, per-item
//!   reservation and admission (Swift `BatchScheduling`).
pub mod batch_outcome;
pub mod file_export;
pub mod filename_time;
pub mod hdr_kind;
pub mod inspection_cache;
pub mod photo_time;
pub mod queue;
pub mod scheduling;
pub mod selection;
pub mod settings;
pub mod track_info;
pub mod workspace;

use crate::{fail, Result};
use std::path::{Path, PathBuf};

const STILLS: [&str; 4] = ["jpg", "jpeg", "heic", "heif"];

fn extension(p: &Path) -> String {
    p.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Swift `AndroidExport.selection`'s movie branch: the one sibling still
/// whose Apple content identifier equals the movie's.
pub fn live_selection(movie: &Path) -> Result<PathBuf> {
    let id = crate::engine::live::pairing::video_identifier(&crate::engine::read(movie)?)?;
    let dir = movie.parent().unwrap_or(Path::new("."));
    let mut matching = Vec::new();
    let entries = std::fs::read_dir(dir).map_err(|e| crate::engine::io_error(dir, e))?;
    for entry in entries.flatten() {
        let p = entry.path();
        if !STILLS.contains(&extension(&p).as_str()) || !p.is_file() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&p) else {
            continue;
        };
        if crate::engine::live::pairing::image_identifier(&bytes)
            .ok()
            .as_deref()
            == Some(&id)
        {
            matching.push(p);
        }
    }
    if matching.len() != 1 {
        return fail("所选视频缺少唯一匹配的静态照片");
    }
    Ok(matching.pop().unwrap())
}
