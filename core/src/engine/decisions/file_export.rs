//! The file-export record of the Apple apps (port of the rules of
//! `FileExportRecord`, `FileExportRequest` and `LibraryImportPolicy` in
//! `apple/macos/Sources/DeliveryModels.swift`, and of the export-record
//! state changes `MacPlatformServices` made around them).
//!
//! The engine already owns export planning, resource discovery, stable
//! names and atomic publication (`engine::export`). These are the decisions
//! the app made on the engine's replies:
//!
//! * which frozen originals a later run still has to export once a
//!   conversion has delivered some of them (`remaining`),
//! * one export item per result folder (`result_items`),
//! * the record's counts, report and state after planning and after the
//!   export, whether the export runs and how it treats existing output
//!   (resume, asking first), and the state of a record that stopped early
//!   (`planned`, `gate`, `finished`, `interrupted`),
//! * the record's summary text and the files it exported (`view`),
//! * whether a Photos import may create an asset for a delivery key
//!   (`library_import`), and whether Photos recognized an imported burst
//!   (`burst_recognized`),
//! * the delivery key itself, the dedupe key of a delivered file
//!   (`delivery_key`): SHA-256 of the core's canonical JSON (object keys
//!   sorted by byte order, compact, serde_json number/string formatting) of
//!   the conversion options with `delivery_revision` and either the Photos
//!   origin (`asset`, `version`, `edited`) or the source's `source_sha256`.
//!   It replaced the Swift `DeliveryStore.key` (a hash over Foundation
//!   `JSONSerialization` bytes); keys of records saved by older app versions
//!   are not translated, so such an item may be imported once more.
//!
//! Values that Swift read with `as? String` / `as? [String]` /
//! `as? [[String:Any]]` are read the same way: a value of another JSON type
//! counts as absent, and an array with one element of the wrong type counts
//! as absent as a whole. Strings that Swift compared with `==` or kept in a
//! `Set<String>` compare as Swift `String`s (canonical equivalence, through
//! the photo-time host's `key`). Request modes: `file-export-remaining`,
//! `file-export-results`, `file-export-record` (with a `stage`),
//! `file-export-view`, `library-import-decision`,
//! `burst-library-recognized`, `delivery-keys` (a list in one call).
use super::photo_time::{self, Host};
use crate::{fail, Error, Result};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

pub const COMPLETED: [&str; 2] = ["converted", "resumed"];
pub const EXPORTED: [&str; 2] = ["copied", "resumed"];

pub const STATE_RUNNING: &str = "正在导出";
pub const STATE_STOPPED: &str = "已停止";
pub const STATE_NOTHING_PENDING: &str = "本轮无待导出项";
pub const STATE_NOTHING_EXPORTABLE: &str = "没有可导出项";
pub const STATE_PARTIAL: &str = "部分失败";
pub const STATE_DONE: &str = "已结束";
pub const STATE_UNFINISHED: &str = "未完成";
pub const STATE_DEFERRED: &str = "待继续（本轮已停止）";

/// Swift `value as? String`.
fn string(v: &Value) -> Option<&str> {
    v.as_str()
}

/// Swift `value as? [[String:Any]]`.
fn objects(v: &Value) -> Option<&Vec<Value>> {
    v.as_array().filter(|a| a.iter().all(Value::is_object))
}

/// Swift `value as? [String]`.
fn strings(v: &Value) -> Option<Vec<&str>> {
    v.as_array()?.iter().map(Value::as_str).collect()
}

fn same(host: &dyn Host, a: &str, b: &str) -> bool {
    a == b || host.key(a) == host.key(b)
}

fn one_of(host: &dyn Host, value: &str, set: &[&str]) -> bool {
    set.iter().any(|s| same(host, value, s))
}

fn insert_source(host: &dyn Host, set: &mut HashSet<String>, source: &str) {
    set.insert(host.key(source));
    if !source.is_empty() {
        let normalized = crate::engine::paths::normalized(std::path::Path::new(source));
        set.insert(host.key(&normalized.to_string_lossy()));
    }
}

fn contains_source(host: &dyn Host, set: &HashSet<String>, source: &str) -> bool {
    if set.contains(&host.key(source)) {
        return true;
    }
    if !source.is_empty() {
        let normalized = crate::engine::paths::normalized(std::path::Path::new(source));
        return set.contains(&host.key(&normalized.to_string_lossy()));
    }
    false
}

/// The sources a conversion report delivered: `source`, `sources` and the
/// burst members' sources of every converted or resumed entry.
pub fn completed_sources(host: &dyn Host, files: &Value) -> HashSet<String> {
    let mut completed = HashSet::new();
    for entry in objects(files).map(Vec::as_slice).unwrap_or_default() {
        if !one_of(host, string(&entry["status"]).unwrap_or(""), &COMPLETED) {
            continue;
        }
        if let Some(source) = string(&entry["source"]) {
            insert_source(host, &mut completed, source);
        }
        for source in strings(&entry["sources"]).unwrap_or_default() {
            insert_source(host, &mut completed, source);
        }
        if let Some(burst) = entry["burst"].as_object() {
            if let Some(members) = objects(burst.get("members").unwrap_or(&Value::Null)) {
                for source in members.iter().filter_map(|m| string(&m["source"])) {
                    insert_source(host, &mut completed, source);
                }
            }
        }
    }
    completed
}

/// Swift `FileExportRequest.remainingOriginals`: the indexes of the frozen
/// export items whose source the conversion report did not deliver. Items
/// that are not all objects stand for no items.
pub fn remaining(host: &dyn Host, items: &Value, files: &Value) -> Vec<usize> {
    let completed = completed_sources(host, files);
    objects(items)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            !contains_source(host, &completed, string(&item["source"]).unwrap_or(""))
        })
        .map(|(i, _)| i)
        .collect()
}

/// Swift `FileExportRequest.results`: the first result of each folder.
pub fn result_items(host: &dyn Host, folders: &[&str]) -> Vec<usize> {
    let mut seen = HashSet::new();
    folders
        .iter()
        .enumerate()
        .filter(|(_, f)| seen.insert(host.key(f)))
        .map(|(i, _)| i)
        .collect()
}

/// Swift `value as? [String:Int]` (JSON integers only).
fn counts(v: &Value) -> Map<String, Value> {
    let Some(object) = v.as_object() else {
        return Map::new();
    };
    if object.values().all(|n| n.as_i64().is_some()) {
        object.clone()
    } else {
        Map::new()
    }
}

fn count(counts: &Map<String, Value>, key: &str) -> i64 {
    counts.get(key).and_then(Value::as_i64).unwrap_or(0)
}

/// After planning: the plan's rejected files are the report so far and
/// their failures the counts; the export is running.
pub fn planned(host: &dyn Host, kind: &Value, files: &Value) -> Value {
    let rejected = objects(files).cloned().unwrap_or_default();
    let failed = rejected
        .iter()
        .filter(|f| same(host, string(&f["status"]).unwrap_or("\u{1}"), "failed"))
        .count();
    let counts = json!({"failed": failed});
    json!({
        "counts": counts,
        "state": STATE_RUNNING,
        "report": {"export_kind": kind, "files": rejected, "counts": counts},
    })
}

/// Whether the export runs after the planned record was saved: not when
/// the run was stopped (stopped state), not when nothing was planned
/// (nothing pending if nothing was rejected either, else nothing
/// exportable). An export resumes complete earlier output and asks about
/// any other existing output.
pub fn gate(
    token_cancelled: bool,
    planned_cancelled: bool,
    plan_count: u64,
    files: &Value,
) -> Value {
    if token_cancelled || planned_cancelled {
        return json!({"export": false, "state": STATE_STOPPED});
    }
    if plan_count == 0 {
        let rejected = objects(files).map_or(0, Vec::len);
        let state = if rejected == 0 {
            STATE_NOTHING_PENDING
        } else {
            STATE_NOTHING_EXPORTABLE
        };
        return json!({"export": false, "state": state});
    }
    json!({"export": true, "existing_output": "resume", "ask_existing_output": true})
}

/// After the export: its counts plus the plan's failures, the plan's
/// rejected files ahead of the exported ones, and the final state.
pub fn finished(
    previous: &Value,
    rejected: &Value,
    result: &Value,
    token_cancelled: bool,
) -> Value {
    let rejected_failed = count(&counts(previous), "failed");
    let mut counts = counts(&result["counts"]);
    let failed = count(&counts, "failed").wrapping_add(rejected_failed);
    counts.insert("failed".into(), json!(failed));
    let mut report = result["report_data"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let mut files = objects(rejected).cloned().unwrap_or_default();
    files.extend(
        objects(report.get("files").unwrap_or(&Value::Null))
            .cloned()
            .unwrap_or_default(),
    );
    report.insert("files".into(), Value::Array(files));
    report.insert("counts".into(), Value::Object(counts.clone()));
    let state = if result["cancelled"].as_bool() == Some(true) || token_cancelled {
        STATE_STOPPED
    } else if failed > 0 {
        STATE_PARTIAL
    } else {
        STATE_DONE
    };
    json!({"counts": counts, "report": report, "state": state})
}

/// A record whose export did not run to its end: stopped before it began
/// (deferred to the next run), or failed (stopped when the run was
/// cancelled, else unfinished).
pub fn interrupted(deferred: bool, cancelled: bool) -> &'static str {
    if deferred {
        STATE_DEFERRED
    } else if cancelled {
        STATE_STOPPED
    } else {
        STATE_UNFINISHED
    }
}

/// Swift `FileExportRecord.summary` and `.outputs`.
pub fn view(
    host: &dyn Host,
    kind: &str,
    record_counts: &Value,
    state: &str,
    report: &Value,
) -> Value {
    let c = counts(record_counts);
    let title = if kind == "original-staging" {
        "未修改照片准备"
    } else if same(host, kind, "originals") {
        "原样导出"
    } else {
        "结果导出"
    };
    let summary = format!(
        "{title}：新增 {} · 复用 {} · 跳过 {} · 失败 {} · {state}",
        count(&c, "copied"),
        count(&c, "resumed"),
        count(&c, "skipped"),
        count(&c, "failed")
    );
    let outputs: Vec<&str> = report
        .as_object()
        .and_then(|r| objects(r.get("files").unwrap_or(&Value::Null)))
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|f| one_of(host, string(&f["status"]).unwrap_or(""), &EXPORTED))
        .flat_map(|f| {
            strings(&f["outputs"]).unwrap_or_else(|| string(&f["output"]).into_iter().collect())
        })
        .collect();
    json!({"summary": summary, "outputs": outputs})
}

/// Swift `LibraryImportPolicy.shouldCreate`: never recreate a missing
/// committed or uncertain asset; only a definitely unsubmitted record (or
/// none) may create.
pub fn library_import(host: &dyn Host, record: &Value, asset_exists: bool) -> Result<bool> {
    let Some(record) = record.as_object() else {
        return Ok(true);
    };
    if asset_exists {
        return Ok(false);
    }
    if record.get("assetID").is_some_and(|v| !v.is_null()) {
        return fail("上次导入的照片已删除或不可读，未自动补回");
    }
    if record
        .get("state")
        .and_then(Value::as_str)
        .is_some_and(|s| same(host, s, "pending"))
    {
        return Ok(true);
    }
    fail("上次入库状态待核对，未自动重复创建照片")
}

/// Swift `BurstLibraryFacts.recognized`: Photos holds exactly the expected
/// assets (more than one, no duplicates), all with one shared nonempty burst
/// identifier, one representative, and all in the identifier's group.
pub fn burst_recognized(
    host: &dyn Host,
    expected: &[&str],
    actual: &[&str],
    identifiers: &[Option<&str>],
    representatives: i64,
    group: &[&str],
) -> bool {
    let set = |v: &[&str]| v.iter().map(|s| host.key(s)).collect::<HashSet<_>>();
    let expected_set = set(expected);
    let nonempty: Vec<&str> = identifiers
        .iter()
        .flatten()
        .copied()
        .filter(|s| !s.is_empty())
        .collect();
    expected.len() > 1
        && expected_set.len() == expected.len()
        && set(actual) == expected_set
        && actual.len() == expected.len()
        && identifiers.len() == expected.len()
        && nonempty.len() == expected.len()
        && set(&nonempty).len() == 1
        && representatives == 1
        && expected_set.is_subset(&set(group))
}

fn str_list(v: &Value) -> Vec<&str> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

pub fn remaining_request(host: &dyn Host, req: &Value) -> Result<Value> {
    Ok(json!({"keep": remaining(host, &req["items"], &req["files"])}))
}

/// Update the frozen export request while keeping its options and item metadata.
pub fn filter_originals_request(host: &dyn Host, req: &Value) -> Result<Value> {
    let mut request = req["request"]
        .as_object()
        .cloned()
        .ok_or_else(|| Error::new("Missing frozen export request"))?;
    let items = request.get("items").unwrap_or(&Value::Null);
    let retained: Vec<_> = remaining(host, items, &req["files"])
        .into_iter()
        .map(|index| items[index].clone())
        .collect();
    request.insert("items".into(), json!(retained));
    Ok(Value::Object(request))
}

pub fn results_request(host: &dyn Host, req: &Value) -> Result<Value> {
    Ok(json!({"keep": result_items(host, &str_list(&req["folders"]))}))
}

pub fn record_request(host: &dyn Host, req: &Value) -> Result<Value> {
    let token = req["token_cancelled"].as_bool().unwrap_or(false);
    match req["stage"].as_str() {
        Some("planned") => Ok(planned(host, &req["kind"], &req["files"])),
        Some("gate") => Ok(gate(
            token,
            req["planned_cancelled"].as_bool() == Some(true),
            req["plan_count"].as_u64().unwrap_or(0),
            &req["files"],
        )),
        Some("finished") => Ok(finished(
            &req["counts"],
            &req["rejected"],
            &req["result"],
            token,
        )),
        Some("interrupted") => Ok(json!({"state": interrupted(
            req["deferred"].as_bool().unwrap_or(false),
            req["cancelled"].as_bool().unwrap_or(false),
        )})),
        _ => fail("未知导出记录阶段"),
    }
}

pub fn view_request(host: &dyn Host, req: &Value) -> Result<Value> {
    Ok(view(
        host,
        req["kind"].as_str().unwrap_or(""),
        &req["counts"],
        req["state"].as_str().unwrap_or(""),
        &req["report"],
    ))
}

pub fn library_import_request(host: &dyn Host, req: &Value) -> Result<Value> {
    let create = library_import(
        host,
        &req["record"],
        req["asset_exists"].as_bool().unwrap_or(false),
    )?;
    Ok(json!({ "create": create }))
}

pub fn burst_request(host: &dyn Host, req: &Value) -> Result<Value> {
    let identifiers: Vec<Option<&str>> = req["identifiers"]
        .as_array()
        .map(|a| a.iter().map(Value::as_str).collect())
        .unwrap_or_default();
    Ok(json!({"recognized": burst_recognized(
        host,
        &str_list(&req["expected"]),
        &str_list(&req["actual"]),
        &identifiers,
        req["representatives"].as_i64().unwrap_or(0),
        &str_list(&req["group"]),
    )}))
}

/// Delivery revision of a direction: files delivered to Apple carry 1.3.1.
fn delivery_revision(direction: &str) -> &'static str {
    if direction == "to-apple" {
        "1.3.1"
    } else {
        "1.3.0"
    }
}

/// The dedupe key of one delivered file. `item`: `direction`, `options` (the
/// conversion options object with this source's cover choices), and either
/// `origin` (`asset_id`, `version`, `edited`) or `source_sha256`.
pub fn delivery_key(item: &Value) -> Result<String> {
    let Some(options) = item["options"].as_object() else {
        return fail("delivery key: options missing");
    };
    let mut values = options.clone();
    let direction = item["direction"].as_str().unwrap_or("");
    values.insert(
        "delivery_revision".into(),
        json!(delivery_revision(direction)),
    );
    if let Some(origin) = item["origin"].as_object() {
        let (Some(asset), Some(version), Some(edited)) = (
            origin.get("asset_id").and_then(Value::as_str),
            origin.get("version").and_then(Value::as_str),
            origin.get("edited").and_then(Value::as_bool),
        ) else {
            return fail("delivery key: origin incomplete");
        };
        values.insert("asset".into(), json!(asset));
        values.insert("version".into(), json!(version));
        values.insert("edited".into(), json!(edited));
    } else if let Some(sha) = item["source_sha256"].as_str() {
        values.insert("source_sha256".into(), json!(sha));
    } else {
        return fail("delivery key: neither origin nor source_sha256");
    }
    let bytes = serde_json::to_vec(&crate::engine::sorted(&Value::Object(values)))
        .map_err(|e| crate::Error::new(format!("delivery key: {e}")))?;
    Ok(crate::sha256_hex(&bytes))
}

/// The host for this platform (Swift `String` equality on Apple platforms).
pub fn system() -> &'static dyn Host {
    photo_time::system()
}

#[cfg(test)]
mod tests {
    use super::*;
    use photo_time::PortableHost;

    #[test]
    fn delivery_key_canonical() {
        let item = json!({"direction":"to-apple","options":{"z":1,"a":{"y":true,"b":"x/y"}},"source_sha256":"ab"});
        let key = delivery_key(&item).unwrap();
        // sha256 of {"a":{"b":"x/y","y":true},"delivery_revision":"1.3.1","source_sha256":"ab","z":1}
        assert_eq!(key, crate::sha256_hex(br#"{"a":{"b":"x/y","y":true},"delivery_revision":"1.3.1","source_sha256":"ab","z":1}"#));
        // option key order does not matter
        let shuffled = json!({"direction":"to-apple","options":{"a":{"b":"x/y","y":true},"z":1},"source_sha256":"ab"});
        assert_eq!(delivery_key(&shuffled).unwrap(), key);
        let origin = json!({"direction":"to-android","options":{},"origin":{"asset_id":"A/L0/001","version":"v","edited":false},"source_sha256":"ignored"});
        assert_eq!(
            delivery_key(&origin).unwrap(),
            crate::sha256_hex(
                br#"{"asset":"A/L0/001","delivery_revision":"1.3.0","edited":false,"version":"v"}"#
            )
        );
        assert!(delivery_key(&json!({"direction":"to-apple","options":{}})).is_err());
        assert!(delivery_key(&json!({"direction":"to-apple","source_sha256":"ab"})).is_err());
    }

    #[test]
    fn remaining_drops_delivered_sources() {
        let items =
            json!([{"source":"/a"},{"source":"/b"},{"source":"/c"},{"source":"/d"},{"x":1}]);
        let files = json!([
            {"status":"converted","source":"/a"},
            {"status":"failed","source":"/b"},
            {"status":"resumed","sources":["/c"],"burst":{"members":[{"source":"/d"}]}},
        ]);
        assert_eq!(remaining(&PortableHost, &items, &files), vec![1, 4]);
        // An entry list with a non-object counts as no entries.
        let bad = json!([{"status":"converted","source":"/a"}, 3]);
        assert_eq!(remaining(&PortableHost, &items, &bad), vec![0, 1, 2, 3, 4]);
        // A `sources` with a non-string is ignored as a whole.
        let mixed = json!([{"status":"converted","sources":["/a", null]}]);
        assert_eq!(remaining(&PortableHost, &items, &mixed).len(), 5);
        // Items that are not all objects stand for none.
        assert!(remaining(&PortableHost, &json!([{"source":"/a"}, "x"]), &files).is_empty());
        // An item without a source is dropped when an entry delivered "".
        let empty = json!([{"status":"converted","source":""}]);
        assert_eq!(
            remaining(&PortableHost, &json!([{}]), &empty),
            Vec::<usize>::new()
        );
    }

    #[cfg(unix)]
    #[test]
    fn remaining_matches_symlinked_and_canonical_paths() {
        let dir = crate::engine::output::WorkDir::new().unwrap();
        let real_dir = dir.path().join("real");
        std::fs::create_dir(&real_dir).unwrap();
        let link_dir = dir.path().join("link");
        std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
        let real_a = real_dir.join("a.jpg");
        let real_b = real_dir.join("b.jpg");
        std::fs::write(&real_a, b"a").unwrap();
        std::fs::write(&real_b, b"b").unwrap();
        let canonical_a = std::fs::canonicalize(&real_a).unwrap();
        let items = json!([
            {"source": link_dir.join("a.jpg")},
            {"source": link_dir.join("b.jpg")}
        ]);
        let files = json!([{"status": "converted", "source": canonical_a}]);
        assert_eq!(remaining(&PortableHost, &items, &files), vec![1]);
    }

    #[test]
    fn results_first_per_folder() {
        assert_eq!(
            result_items(&PortableHost, &["/a", "/b", "/a", "/c", "/b"]),
            vec![0, 1, 3]
        );
    }

    #[test]
    fn record_stages() {
        let files = json!([{"status":"failed","source":"/x"},{"status":"skipped"}]);
        let p = planned(&PortableHost, &json!("originals"), &files);
        assert_eq!(p["counts"], json!({"failed":1}));
        assert_eq!(p["state"], STATE_RUNNING);
        assert_eq!(p["report"]["files"].as_array().unwrap().len(), 2);
        assert_eq!(
            gate(false, false, 0, &json!([]))["state"],
            STATE_NOTHING_PENDING
        );
        assert_eq!(
            gate(false, false, 0, &files)["state"],
            STATE_NOTHING_EXPORTABLE
        );
        assert_eq!(gate(true, false, 3, &files)["state"], STATE_STOPPED);
        assert_eq!(gate(false, true, 3, &files)["state"], STATE_STOPPED);
        assert_eq!(gate(false, false, 3, &files)["existing_output"], "resume");
        let result = json!({"counts":{"copied":2,"failed":0},"cancelled":false,
            "report_data":{"export_kind":"originals","files":[{"status":"copied","output":"/o/a"}]}});
        let f = finished(&json!({"failed":1}), &files, &result, false);
        assert_eq!(f["counts"], json!({"copied":2,"failed":1}));
        assert_eq!(f["state"], STATE_PARTIAL);
        assert_eq!(f["report"]["files"].as_array().unwrap().len(), 3);
        let ok = finished(&json!({"failed":0}), &json!([]), &result, false);
        assert_eq!(ok["state"], STATE_DONE);
        assert_eq!(
            finished(&json!({}), &json!([]), &result, true)["state"],
            STATE_STOPPED
        );
        // Counts that are not all integers count as none.
        let odd = json!({"counts":{"copied":1.5},"report_data":3});
        assert_eq!(
            finished(&json!({}), &json!([]), &odd, false)["counts"],
            json!({"failed":0})
        );
        assert_eq!(interrupted(true, true), STATE_DEFERRED);
        assert_eq!(interrupted(false, true), STATE_STOPPED);
        assert_eq!(interrupted(false, false), STATE_UNFINISHED);
    }

    #[test]
    fn view_summary_and_outputs() {
        let report = json!({"files":[{"status":"copied","output":"/a"},{"status":"resumed","output":"/b"},
            {"status":"failed","output":"/c"},{"status":"copied"}]});
        let v = view(
            &PortableHost,
            "originals",
            &json!({"copied":2,"failed":1}),
            "已结束",
            &report,
        );
        assert_eq!(
            v["summary"],
            "原样导出：新增 2 · 复用 0 · 跳过 0 · 失败 1 · 已结束"
        );
        assert_eq!(v["outputs"], json!(["/a", "/b"]));
        let r = view(&PortableHost, "results", &json!(null), "x", &json!(null));
        assert_eq!(
            r["summary"],
            "结果导出：新增 0 · 复用 0 · 跳过 0 · 失败 0 · x"
        );
    }

    #[test]
    fn library_import_policy() {
        let h = &PortableHost;
        assert!(library_import(h, &json!(null), false).unwrap());
        assert!(!library_import(h, &json!({"state":"done","assetID":"a"}), true).unwrap());
        assert!(library_import(h, &json!({"state":"done","assetID":"a"}), false).is_err());
        assert!(library_import(h, &json!({"state":"pending"}), false).unwrap());
        assert!(library_import(h, &json!({"state":"submitting"}), false).is_err());
    }

    #[test]
    fn burst_facts() {
        let h = &PortableHost;
        let ids = ["a", "b", "c"];
        let g = [Some("g"), Some("g"), Some("g")];
        assert!(burst_recognized(h, &ids, &ids, &g, 1, &ids));
        assert!(!burst_recognized(h, &ids, &ids, &g, 2, &ids));
        assert!(!burst_recognized(
            h,
            &["a"],
            &["a"],
            &[Some("g")],
            1,
            &["a"]
        ));
        assert!(!burst_recognized(
            h,
            &ids,
            &ids,
            &[Some("g"), Some(""), Some("g")],
            1,
            &ids
        ));
        assert!(!burst_recognized(h, &ids, &ids, &g, 1, &["a", "b"]));
        assert!(!burst_recognized(
            h,
            &["a", "a", "b"],
            &["a", "a", "b"],
            &g,
            1,
            &ids
        ));
    }
}
