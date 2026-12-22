//! What a finished batch means for the app (request modes `batch-outcome`
//! and `batch-job-settings`): a port of the macOS `ConversionReport`
//! (per-file category, `isOriginalCopy`, the historical `copied` counter,
//! the summary with the static photos split from the skipped ones, the
//! completion status), of `NativeBatch.expectedNames` and the candidate role
//! helpers (the result files of each entry), and of the settings a job is
//! run with (`WorkspaceModel.launchConversion`: a job with no motion target
//! outside a burst runs as plain Live Photos with the primary track and no
//! cover choices; a confirmed manual midpoint forces `missing_time`
//! `midpoint`).
//!
//! Pure: the report rows (`report_data.files`) and the counts come in, one
//! call answers every row. A row is read the way the Swift code read it:
//! a field of the wrong JSON type counts as absent, and a `files` list with
//! a non-object element is no list at all.
use super::queue::State;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The summary line: converted, unchanged, existing, still, skipped (not
/// still) and failed.
pub fn summary(counts: &BTreeMap<String, i64>, still: i64) -> String {
    let n = |k: &str| counts.get(k).copied().unwrap_or(0);
    format!(
        "转换 {} · 原样输出 {} · 已有 {} · 静态 {} · 跳过 {} · 失败 {}",
        n("converted"),
        n("copied"),
        n("resumed"),
        still,
        (n("skipped").saturating_sub(still)).max(0),
        n("failed")
    )
}

/// The status line of a finished (or stopped) batch.
pub fn status(counts: &BTreeMap<String, i64>, cancelled: bool) -> &'static str {
    if cancelled {
        "任务已停止"
    } else if counts.get("failed").copied().unwrap_or(0) > 0 {
        "已完成，部分文件需要检查"
    } else {
        "处理完成"
    }
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// Swift `ConversionReport.isOriginalCopy`: an explicit processing kind
/// decides; else a burst row marked independent, or one with members and no
/// UUID (older reports), is an unchanged copy.
pub fn is_original_copy(entry: &Value) -> bool {
    if let Some(kind) = text(entry, "processing_kind") {
        return kind == "original-copy";
    }
    let Some(burst) = entry.get("burst").and_then(Value::as_object) else {
        return false;
    };
    if burst.get("independent").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    match burst.get("members").and_then(Value::as_array) {
        Some(m) if !m.is_empty() => matches!(burst.get("uuid"), None | Some(Value::Null)),
        _ => false,
    }
}

/// The category a row is shown and counted under.
pub fn category(entry: &Value) -> State {
    let status = text(entry, "status").unwrap_or("");
    if is_original_copy(entry) && (status == "converted" || status == "resumed") {
        State::Copied
    } else if text(entry, "classification") == Some("static") {
        State::Static
    } else {
        State::from_code(status).unwrap_or(State::Failed)
    }
}

/// The counts as shown: reports from before the explicit `copied` counter
/// count their unchanged copies as converted.
pub fn displayed_counts(counts: &BTreeMap<String, i64>, files: &[Value]) -> BTreeMap<String, i64> {
    let mut out = counts.clone();
    if !out.contains_key("copied") {
        let unchanged = files
            .iter()
            .filter(|f| is_original_copy(f) && text(f, "status") == Some("converted"))
            .count() as i64;
        out.insert("copied".into(), unchanged);
        let converted = out.get("converted").copied().unwrap_or(0);
        out.insert(
            "converted".into(),
            (converted.saturating_sub(unchanged)).max(0),
        );
    }
    out
}

/// Separators of the host's paths: `/`, plus `\\` on Windows (Apple paths,
/// and so the Swift rule, only ever use `/`).
fn is_separator(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

fn last_component(path: &str) -> &str {
    let trimmed = path.trim_end_matches(is_separator);
    if trimmed.is_empty() {
        return if path.is_empty() { "" } else { "/" };
    }
    trimmed.rsplit(is_separator).next().unwrap_or(trimmed)
}

fn stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

/// Swift `NativeBatch.expectedNames`: the files a conversion of `source`
/// writes when its manifest does not list them.
pub fn expected_names(source: &str, output_mode: &str, cover: bool) -> BTreeMap<String, String> {
    let name = last_component(source);
    let mut names = BTreeMap::new();
    if output_mode != "auxiliary-only" {
        names.insert("still".to_string(), name.to_string());
        names.insert("video".to_string(), format!("{}.mov", stem(name)));
    }
    if cover {
        names.insert("still".to_string(), format!("{}.jpg", stem(name)));
    }
    if output_mode == "livephoto+auxiliary" || output_mode == "auxiliary-only" {
        names.insert(
            "auxiliary".to_string(),
            format!("{}.auxiliary.mov", stem(name)),
        );
    }
    names
}

/// `original` or `candidate_<n>` with n ≥ 0.
pub fn is_candidate_photo_role(role: &str) -> bool {
    role == "original"
        || role
            .strip_prefix("candidate_")
            .and_then(|n| n.parse::<i64>().ok())
            .is_some_and(|n| n >= 0)
}

/// The movie role beside a candidate photo role.
pub fn candidate_video_role(photo_role: &str) -> String {
    if photo_role == "original" {
        "original_video".into()
    } else {
        format!("candidate_video_{}", &photo_role["candidate_".len()..])
    }
}

fn string_map(v: Option<&Value>) -> Option<BTreeMap<String, String>> {
    v?.as_object()?
        .iter()
        .map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
        .collect()
}

/// The JSON `files` list the way Swift casts it (`as? [[String:Any]]`).
pub fn files(v: &Value) -> Vec<Value> {
    match v.as_array() {
        Some(a) if a.iter().all(Value::is_object) => a.clone(),
        _ => Vec::new(),
    }
}

fn counts(v: &Value) -> BTreeMap<String, i64> {
    v.as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_i64().map(|n| (k.clone(), n)))
                .collect()
        })
        .unwrap_or_default()
}

fn names_json(names: &BTreeMap<String, String>) -> Value {
    Value::Object(
        names
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect::<Map<_, _>>(),
    )
}

/// `{"mode":"batch-outcome","files":[…],"counts":{…},"cancelled":bool,
/// "output_mode":"…","cover_sources":["…"],"plan":{…}}`
pub fn request(req: &Value) -> Value {
    let files = files(&req["files"]);
    let counts = displayed_counts(&counts(&req["counts"]), &files);
    let output_mode = text(req, "output_mode").unwrap_or("livephoto");
    let covers: BTreeSet<&str> = req["cover_sources"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    // Plan ids by path, for a caller that planned its items (`batch-plan`).
    let ids: HashMap<&str, &str> = req["plan"]["items"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|i| Some((text(i, "path")?, text(i, "id")?)))
                .collect()
        })
        .unwrap_or_default();
    // `result_files`: also each row's result files as paths, the photo
    // first (`still`, `static` or `motionphoto`), then the movie; the names
    // a run verified (`verification.output_files`) stand in for a row that
    // lists none (iOS shows and saves exactly these).
    let deliver = req["result_files"].as_bool() == Some(true);
    let mut reported = BTreeSet::new();
    let mut still = 0i64;
    let items: Vec<Value> = files
        .iter()
        .enumerate()
        .map(|(index, f)| {
            let state = category(f);
            if state == State::Static {
                still += 1;
            }
            let source = text(f, "source").unwrap_or("");
            let written = string_map(f.get("output_files")).or_else(|| {
                if deliver {
                    string_map(f.get("verification").and_then(|v| v.get("output_files")))
                } else {
                    None
                }
            });
            let names = written
                .clone()
                .unwrap_or_else(|| expected_names(source, output_mode, covers.contains(source)));
            let written = written.unwrap_or_default();
            let candidates: Vec<Value> = written
                .keys()
                .filter(|r| is_candidate_photo_role(r))
                .map(|r| {
                    json!({"role": r, "photo": written[r],
                           "video": written.get(&candidate_video_role(r))})
                })
                .collect();
            let mut v = json!({
                "index": index,
                "source": source,
                "output": text(f, "output"),
                "category": state.code(),
                "original_copy": is_original_copy(f),
                "detail": text(f, "detail").or_else(|| text(f, "error")).unwrap_or(""),
                "files": names_json(&names),
                "candidates": candidates,
            });
            if deliver {
                let output = text(f, "output");
                let paths: Vec<String> = match output {
                    Some(dir) if f["verification"]["flat_namespace"].is_string() => names
                        .iter()
                        .filter(|(role, _)| !crate::engine::folder_export::archive(role))
                        .map(|(_, n)| format!("{}/{}", dir.trim_end_matches('/'), n))
                        .collect(),
                    Some(dir) => ["still", "static", "motionphoto", "video"]
                        .iter()
                        .filter_map(|r| names.get(*r))
                        .map(|n| format!("{}/{}", dir.trim_end_matches('/'), n))
                        .collect(),
                    None => Vec::new(),
                };
                v["result_files"] = json!(paths);
            }
            if let Some(id) = ids.get(source) {
                reported.insert(*id);
                v["id"] = json!(id);
            }
            v
        })
        .collect();
    let mut out = json!({
        "items": items,
        "counts": counts,
        "static": still,
        "skipped_other": (counts.get("skipped").copied().unwrap_or(0).saturating_sub(still)).max(0),
        "summary": summary(&counts, still),
        "status": status(&counts, req["cancelled"].as_bool() == Some(true)),
    });
    if let Some(order) = req["plan"]["active"].as_array() {
        let missing: Vec<&str> = order
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| !reported.contains(id))
            .collect();
        out["unreported"] = json!(missing);
    }
    out
}

/// One job's target facts: `motion`, `burst` (a burst member) and
/// `manual_midpoint` (a confirmed manual midpoint for that source).
#[derive(Clone, Copy, Debug, Default)]
pub struct Target {
    pub motion: bool,
    pub burst: bool,
    pub manual_midpoint: bool,
}

/// The settings a job overrides: `export_mode` / `track` / clearing the
/// cover choices when no target is a motion photo outside a burst, and
/// `missing_time` when any target has a manual midpoint.
pub fn job_settings(targets: &[Target]) -> Value {
    let plain = !targets.iter().any(|t| t.motion && !t.burst);
    let midpoint = targets.iter().any(|t| t.manual_midpoint);
    json!({
        "export_mode": if plain { json!("livephoto") } else { Value::Null },
        "track": if plain { json!("primary") } else { Value::Null },
        "clear_covers": plain,
        "missing_time": if midpoint { json!("midpoint") } else { Value::Null },
    })
}

/// `{"mode":"batch-job-settings","targets":[{"motion":bool,"burst":bool,"manual_midpoint":bool}]}`
pub fn job_settings_request(req: &Value) -> Value {
    let flag = |t: &Value, k: &str| t[k].as_bool() == Some(true);
    let targets: Vec<Target> = req["targets"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|t| Target {
                    motion: flag(t, "motion"),
                    burst: flag(t, "burst"),
                    manual_midpoint: flag(t, "manual_midpoint"),
                })
                .collect()
        })
        .unwrap_or_default();
    job_settings(&targets)
}
