//! Request mode `batch-plan`: the decisions of a batch without running it.
//!
//! Pure: every fact comes in with the request (paths, scan rows, the
//! current version of each file); nothing is read from disk. The
//! classification, burst grouping, target naming and clash check are the
//! same [`batch::plan`] that `batch::run` executes, so a plan and a run of
//! the same files and rows agree.
use super::batch::{self, Kind, CLASH, SOURCE_LIST_CHANGED};
use super::decisions::settings::{preset_direction, preset_vendor};
use super::identity::SourceVersion;
use super::options::ConversionOptions;
use super::output::{expected_names, names_json};
use super::paths::{self, standard_compare, PHOTO_EXTENSIONS};
use super::request::row_from_json;
use super::scanrow::ScanRow;
use crate::{Error, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

fn choice<'a>(req: &Value, key: &str, allowed: &[&'a str]) -> Result<&'a str> {
    match req.get(key) {
        None | Some(Value::Null) => Ok(allowed[0]),
        Some(v) => match v.as_str() {
            Some(s) if allowed.contains(&s) => Ok(allowed.iter().find(|a| **a == s).unwrap()),
            _ => crate::fail(format!(
                "batch-plan: {key} must be one of {}",
                allowed.join("|")
            )),
        },
    }
}

/// `"dev:ino:size:mtime_ns:ctime_ns"` (the burst plan's member form) or the
/// scan row's `version` object.
pub fn version_from_json(v: &Value) -> Option<SourceVersion> {
    if let Some(s) = v.as_str() {
        let p: Vec<&str> = s.split(':').collect();
        if p.len() != 5 {
            return None;
        }
        return Some(SourceVersion {
            device: p[0].parse().ok()?,
            inode: p[1].parse().ok()?,
            size: p[2].parse().ok()?,
            modified_ns: p[3].parse().ok()?,
            changed_ns: p[4].parse().ok()?,
        });
    }
    let num = |k: &str| {
        v[k].as_u64()
            .or_else(|| v[k].as_str().and_then(|s| s.parse().ok()))
    };
    Some(SourceVersion {
        device: num("device")?,
        inode: num("inode")?,
        size: num("size")?,
        modified_ns: v["modified_ns"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .or_else(|| v["modified_ns"].as_i64().map(i128::from))?,
        changed_ns: v["changed_ns"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .or_else(|| v["changed_ns"].as_i64().map(i128::from))?,
    })
}

/// The deepest folder holding every path's parent (lexical).
fn common_parent(paths: &[&Path]) -> PathBuf {
    let mut base: Option<Vec<Component>> = None;
    for p in paths {
        let parent: Vec<Component> = p
            .parent()
            .map(|x| x.components().collect())
            .unwrap_or_default();
        base = Some(match base {
            None => parent,
            Some(b) => b
                .into_iter()
                .zip(parent)
                .take_while(|(a, b)| a == b)
                .map(|(a, _)| a)
                .collect(),
        });
    }
    base.unwrap_or_default().iter().collect()
}

fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

struct Item {
    id: String,
    path: PathBuf,
    relative: String,
    row: Option<ScanRow>,
    /// The row was given but cannot be trusted (no version, or changed).
    stale: bool,
    reject: Option<&'static str>,
}

/// One [`batch::plan`] per item, merged back into one [`batch::Plan`]
/// (indices are the items' positions; each item's root is its own).
fn per_item(items: Vec<&Item>, roots: &[PathBuf], options: &ConversionOptions) -> batch::Plan {
    let mut all = batch::plan(Vec::new(), Vec::new(), Vec::new(), options, &[]);
    for (k, item) in items.iter().enumerate() {
        let one = batch::plan(
            vec![item.path.clone()],
            vec![item.relative.clone()],
            vec![item.row.clone()],
            options,
            std::slice::from_ref(&roots[k]),
        );
        all.entries.extend(one.entries);
        all.relatives.extend(one.relatives);
        all.rows.extend(one.rows);
        all.kinds.extend(one.kinds);
        for (_, (p, _)) in one.burst_jobs {
            all.burst_jobs.insert(k, (p, vec![k]));
        }
        all.statics.extend(one.statics.iter().map(|_| k));
        all.active.extend(one.active.iter().map(|_| k));
        all.targets.extend(one.targets);
        all.flat_namespaces.extend(one.flat_namespaces);
        all.total += one.total;
    }
    all.clash = !all.conflicting_entries().is_empty();
    all
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Mirror,
    PerItem,
}

impl Layout {
    fn parse(req: &Value) -> Result<Self> {
        Ok(match choice(req, "layout", &["mirror", "per-item"])? {
            "per-item" => Self::PerItem,
            _ => Self::Mirror,
        })
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Mirror => "mirror",
            Self::PerItem => "per-item",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Listing {
    Recursive,
    TopLevel,
}

impl Listing {
    fn parse(req: &Value) -> Result<Self> {
        Ok(match choice(req, "listing", &["recursive", "top-level"])? {
            "top-level" => Self::TopLevel,
            _ => Self::Recursive,
        })
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Recursive => "recursive",
            Self::TopLevel => "top-level",
        }
    }
}

struct PlanRequest {
    layout: Layout,
    listing: Listing,
    existing: &'static str,
    stop: &'static str,
    require_motion: bool,
    options: ConversionOptions,
    output: PathBuf,
    base: Option<PathBuf>,
    items: Vec<Item>,
}

enum PlanRejection {
    DuplicateId(String),
    InvalidId(String),
    SourceListChanged,
    OutsideBase(String),
}

impl PlanRejection {
    fn into_json(self) -> Value {
        let (code, message) = match self {
            Self::DuplicateId(id) => ("duplicate-id", id),
            Self::InvalidId(id) => ("invalid-id", id),
            Self::SourceListChanged => ("source-list-changed", SOURCE_LIST_CHANGED.to_owned()),
            Self::OutsideBase(message) => ("outside-base", message),
        };
        json!({"items": [], "order": [], "active": [], "total": 0,
            "error": {"code": code, "message": message}})
    }
}

enum PlanError {
    InvalidRequest(Error),
    Rejected(PlanRejection),
}

impl From<Error> for PlanError {
    fn from(error: Error) -> Self {
        Self::InvalidRequest(error)
    }
}

struct PlannedBatch {
    request: PlanRequest,
    base: PathBuf,
    kept: Vec<usize>,
    plan: batch::Plan,
}

/// Decode and validate the caller's request, then project the calculated plan
/// back into the existing wire format.
pub fn request(req: &Value) -> Result<Value> {
    match decode_request(req).and_then(|request| build_plan(request).map_err(PlanError::Rejected)) {
        Ok(plan) => Ok(plan.into_json()),
        Err(PlanError::Rejected(rejection)) => Ok(rejection.into_json()),
        Err(PlanError::InvalidRequest(error)) => Err(error),
    }
}

fn decode_request(req: &Value) -> std::result::Result<PlanRequest, PlanError> {
    let layout = Layout::parse(req)?;
    let listing = Listing::parse(req)?;
    let existing = choice(req, "existing", &["ask", "resume", "skip", "overwrite"])?;
    let stop = choice(req, "stop", &["immediate", "after-current"])?;
    let require_motion = req["require_motion"].as_bool().unwrap_or(false);
    let mut raw = req["options"].as_object().cloned().unwrap_or_default();
    if let Some(d) = req["direction"].as_str() {
        raw.insert("direction".into(), json!(d));
    } else if let Some(p) = req["preset"].as_str() {
        // A target preset as the user picked it (case-insensitive):
        // `apple` → to-apple, anything else → to-android with that
        // vendor, Google for an unknown one (`settings::preset_*`).
        let p = p.to_lowercase();
        raw.insert("direction".into(), json!(preset_direction(&p)));
        if preset_direction(&p) == "to-android" {
            raw.insert("vendor".into(), json!(preset_vendor(&p)));
        }
    }
    if let Some(folder_export) = req["folder_export"].as_bool() {
        raw.insert("folder_export".into(), json!(folder_export));
    } else {
        raw.entry("folder_export")
            .or_insert(json!(layout == Layout::Mirror));
    }
    if let Some(data) = req["export_data_files"].as_bool() {
        raw.insert("export_data_files".into(), json!(data));
    }
    let options = ConversionOptions::from_request(&Value::Object(raw));
    let Some(output) = req["output"].as_str().map(PathBuf::from) else {
        return Err(Error::new("batch-plan: output is required").into());
    };
    let given = req["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut ids = HashSet::new();
    let mut items: Vec<Item> = Vec::new();
    for v in given {
        let (Some(id), Some(path)) = (v["id"].as_str(), v["path"].as_str()) else {
            return Err(Error::new("batch-plan: every item needs an id and a path").into());
        };
        if !ids.insert(id.to_owned()) {
            return Err(PlanError::Rejected(PlanRejection::DuplicateId(id.into())));
        }
        if layout == Layout::PerItem
            && (id.is_empty() || id == "." || id == ".." || id.contains(['/', '\\']))
        {
            return Err(PlanError::Rejected(PlanRejection::InvalidId(id.into())));
        }
        let path = PathBuf::from(path);
        let row = v
            .get("row")
            .filter(|r| r.is_object())
            .and_then(row_from_json);
        if row.as_ref().is_some_and(|r| r.source != path) {
            return Err(PlanError::Rejected(PlanRejection::SourceListChanged));
        }
        let version = v.get("version").and_then(version_from_json);
        let usable = row.as_ref().is_some_and(|r| r.matches_version(version));
        items.push(Item {
            id: id.to_owned(),
            stale: row.is_some() && !usable,
            row: if usable { row } else { None },
            path,
            relative: String::new(),
            reject: None,
        });
    }
    Ok(PlanRequest {
        layout,
        listing,
        existing,
        stop,
        require_motion,
        options,
        output,
        base: req["base"].as_str().map(PathBuf::from),
        items,
    })
}

fn build_plan(mut request: PlanRequest) -> std::result::Result<PlannedBatch, PlanRejection> {
    let PlanRequest {
        layout,
        listing,
        require_motion,
        options,
        output,
        items,
        base: supplied_base,
        ..
    } = &mut request;
    let base = supplied_base.take().unwrap_or_else(|| {
        common_parent(
            &items
                .iter()
                .map(|item| item.path.as_path())
                .collect::<Vec<_>>(),
        )
    });
    let mut seen = HashSet::new();
    for item in items.iter_mut() {
        let name = paths::file_name(&item.path);
        item.relative = match item.path.strip_prefix(&base) {
            Ok(r) if *layout == Layout::Mirror => slash(r),
            Ok(_) => name.clone(),
            Err(_) => {
                let s = slash(&item.path);
                let message = format!("输入文件位于所选目录之外：{s} / {}", slash(&base));
                return Err(PlanRejection::OutsideBase(message));
            }
        };
        let nested = item
            .path
            .strip_prefix(&base)
            .is_ok_and(|r| r.components().count() > 1);
        item.reject = if !seen.insert(item.path.clone()) {
            Some("duplicate")
        } else if !PHOTO_EXTENSIONS.contains(&paths::extension(&item.path).as_str()) {
            Some("not-photo")
        } else if *listing == Listing::TopLevel && nested {
            Some("nested")
        } else if *listing == Listing::TopLevel && name.starts_with('.') {
            Some("hidden")
        } else if *require_motion {
            match &item.row {
                None if item.stale => Some("stale-scan"),
                None => Some("not-scanned"),
                Some(r) if r.is_motion => None,
                Some(r) if r.confirmed_static => Some("static"),
                Some(_) => Some("not-motion"),
            }
        } else {
            None
        };
    }
    // Selection order: the full path, Finder-style (`paths::selection`).
    let mut kept: Vec<usize> = (0..items.len())
        .filter(|i| items[*i].reject.is_none())
        .collect();
    kept.sort_by(|a, b| standard_compare(&slash(&items[*a].path), &slash(&items[*b].path)));
    let roots: Vec<PathBuf> = kept
        .iter()
        .map(|i| {
            if *layout == Layout::Mirror {
                output.clone()
            } else {
                output.join(&items[*i].id)
            }
        })
        .collect();
    let plan = if *layout == Layout::PerItem {
        // Each item is its own run: plan it alone (no burst group spans items).
        per_item(kept.iter().map(|i| &items[*i]).collect(), &roots, options)
    } else {
        batch::plan(
            kept.iter().map(|i| items[*i].path.clone()).collect(),
            kept.iter().map(|i| items[*i].relative.clone()).collect(),
            kept.iter().map(|i| items[*i].row.clone()).collect(),
            options,
            &roots,
        )
    };
    Ok(PlannedBatch {
        request,
        base,
        kept,
        plan,
    })
}

impl PlannedBatch {
    fn into_json(self) -> Value {
        let Self {
            request,
            base,
            kept,
            plan,
        } = self;
        let PlanRequest {
            layout,
            listing,
            existing,
            stop,
            require_motion,
            options,
            output,
            items,
            ..
        } = request;
        let target_of: HashMap<usize, &PathBuf> =
            plan.active.iter().copied().zip(&plan.targets).collect();
        let namespace_of: HashMap<_, _> = plan
            .active
            .iter()
            .copied()
            .zip(&plan.flat_namespaces)
            .collect();
        let conflicting = if plan.clash {
            plan.conflicting_entries()
        } else {
            HashSet::new()
        };
        let leader_of: HashMap<usize, usize> = plan
            .burst_jobs
            .iter()
            .flat_map(|(leader, (_, members))| members.iter().map(move |m| (*m, *leader)))
            .collect();
        let mut out: Vec<Value> = Vec::new();
        for (k, i) in kept.iter().enumerate() {
            let item = &items[*i];
            let row = plan.rows[k].as_ref();
            let (classification, action, reason) = match plan.kinds[k] {
                Kind::Static => ("static", "skip-static", "static"),
                Kind::StaticHdr => ("static-hdr", "convert", "static-hdr"),
                Kind::TimeRepair => ("time-repair", "convert", "time-repair"),
                Kind::BurstLeader => ("burst-leader", "convert", "burst-group"),
                Kind::BurstFollower => ("burst-follower", "follow", "burst-member"),
                Kind::Convert => match row {
                    None if item.stale => ("unknown", "inspect", "stale-scan"),
                    None => ("unknown", "inspect", "not-scanned"),
                    Some(r) if r.is_motion => ("motion", "convert", "motion"),
                    Some(_) => ("unknown", "convert", "unconfirmed"),
                },
            };
            let target = target_of
                .get(&k)
                .or_else(|| leader_of.get(&k).and_then(|l| target_of.get(l)))
                .copied();
            let namespace = namespace_of
                .get(&k)
                .or_else(|| leader_of.get(&k).and_then(|l| namespace_of.get(l)))
                .copied()
                .and_then(Option::as_deref);
            let mut names = match plan.kinds[k] {
                Kind::Convert
                    if options.direction == "to-apple" && row.is_some_and(|r| r.is_motion) =>
                {
                    names_json(&expected_names(&item.path, &options))
                }
                Kind::TimeRepair => json!({"static": paths::file_name(&item.path)}),
                _ => Value::Null,
            };
            if let Some(ns) = namespace {
                let heic = options.direction == "to-android" && options.android.container == "heic";
                if plan.kinds[k] == Kind::Convert {
                    names = if options.direction == "to-apple" {
                        json!({"auxiliary":format!("{}.auxiliary.mov", paths::stem(&item.path))})
                    } else {
                        json!({"motionphoto":super::output::motionphoto_name(&item.path, heic)})
                    };
                } else if plan.kinds[k] == Kind::BurstLeader || plan.kinds[k] == Kind::BurstFollower
                {
                    names = json!({"frame":paths::file_name(&item.path)});
                }
                if let Some(names) = names.as_object_mut() {
                    for name in names.values_mut() {
                        *name = json!(super::folder_export::name(ns, name.as_str().unwrap()));
                    }
                }
            }
            let mut v = json!({
                "id": item.id,
                "path": paths::json(&item.path),
                "relative": plan.relatives[k],
                "classification": classification,
                "action": action,
                "reason": reason,
                "target": target.map(|t| paths::json(t)),
                "expected_names": names,
                "flat_namespace": namespace,
                "data_file": if options.export_data_files { namespace.map(|ns| super::folder_export::name(ns, super::output::MANIFEST)) } else { None },
            });
            if let Some(l) = leader_of.get(&k) {
                v["burst_leader"] = json!(items[kept[*l]].id);
            }
            if conflicting.contains(&k) {
                v["clash"] = json!(true);
            }
            out.push(v);
        }
        for item in items.iter().filter(|i| i.reject.is_some()) {
            out.push(json!({
                "id": item.id,
                "path": paths::json(&item.path),
                "relative": item.relative,
                "classification": match &item.row {
                    Some(r) if r.is_motion => "motion",
                    Some(r) if r.confirmed_static => "static",
                    _ => "unknown",
                },
                "action": "reject",
                "reason": item.reject,
                "target": null,
                "expected_names": null,
            }));
        }
        let id = |k: &usize| json!(items[kept[*k]].id);
        json!({
            "base": paths::json(&base),
            "output": paths::json(&output),
            "direction": options.direction,
            "layout": layout.as_str(),
            "listing": listing.as_str(),
            "existing": existing,
            "stop": stop,
            "require_motion": require_motion,
            "order": (0..kept.len()).map(|k| id(&k)).collect::<Vec<_>>(),
            "active": plan.active.iter().map(id).collect::<Vec<_>>(),
            "total": plan.total,
            "items": out,
            "effective_options": options.json(),
            "error": if plan.clash { json!({"code": "output-collision", "message": CLASH}) } else { Value::Null },
        })
    }
}
