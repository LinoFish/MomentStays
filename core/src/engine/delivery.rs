//! Post-batch delivery. The host supplies OS callbacks for Photos, sharing and
//! conflict dialogs. Frozen requests and verified resources survive retries.
use super::{
    decisions::{batch_outcome, file_export, settings},
    delivery_store::{
        self, DeliveredFile, DeliveryStore, DeliveryTask, FileExportRecord, LibraryOrigin,
    },
    export, failure, paths,
    request::{self, Events},
    Native, StopToken,
};
use crate::{Error, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
};

pub(super) struct OriginalRoute {
    pub needs_folder: bool,
    folder: bool,
    stage: bool,
}

pub(super) fn original_route(destination: &str, choice: &str) -> OriginalRoute {
    let same = choice == "sameLocation";
    let separate = choice == "separateLocation";
    OriginalRoute {
        needs_folder: separate,
        folder: separate || (same && !settings::uses_cache(destination)),
        stage: same && (settings::imports_photos(destination) || settings::shares(destination)),
    }
}

fn parse<T: DeserializeOwned>(value: &Value) -> Result<T> {
    serde_json::from_value(value.clone()).map_err(|e| Error::new(format!("交付记录无效：{e}")))
}

fn encode(value: &Value) -> Result<String> {
    serde_json::to_vec(value)
        .map(|v| STANDARD.encode(v))
        .map_err(|e| Error::new(e.to_string()))
}

fn decode(text: &str) -> Result<Value> {
    let bytes = STANDARD
        .decode(text)
        .map_err(|e| Error::new(e.to_string()))?;
    serde_json::from_slice(&bytes).map_err(|e| Error::new(e.to_string()))
}

fn export_record(kind: &str, output: String, request: &Value) -> Result<FileExportRecord> {
    parse(&json!({"kind":kind,"output":output,"request":encode(request)?}))
}

fn destination(task: &DeliveryTask) -> &str {
    task.settings["destination"].as_str().unwrap_or("folder")
}

fn initialize(store: &DeliveryStore, task: &mut DeliveryTask, req: &Value) -> Result<()> {
    task.record_history = Some(req["record_history"].as_bool().unwrap_or(false));
    let route = original_route(destination(task), req["choice"].as_str().unwrap_or("none"));
    let uses_cache = settings::uses_cache(destination(task));
    let task_dir = if !task.keeps_history() && (uses_cache || route.stage) {
        scratch_task_folder(store, task, req)?
    } else {
        store.validated_task_folder(&task.id)?
    };
    if uses_cache {
        task.output = task_dir.join("Converted").to_string_lossy().into_owned();
    }
    let originals = &req["originals"];
    if route.folder {
        let output = if route.needs_folder {
            req["original_output"]
                .as_str()
                .filter(|p| Path::new(p).is_absolute())
                .ok_or_else(|| Error::new("请选择未修改照片的导出目录"))?
                .to_owned()
        } else {
            task.output.clone()
        };
        if req["originals_only"] == true {
            task.output = output.clone();
        }
        task.original_export = Some(export_record("originals", output, originals)?);
    }
    if route.stage {
        let mut staged = originals.clone();
        staged["folder_export"] = json!(false);
        staged["library_originals"] = json!(true);
        staged["export_data_files"] = json!(false);
        task.original_staging = Some(export_record(
            "originals",
            task_dir.join("Unmodified").to_string_lossy().into_owned(),
            &staged,
        )?);
    }
    store.save_task(task)
}

fn scratch_task_folder(
    store: &DeliveryStore,
    task: &DeliveryTask,
    req: &Value,
) -> Result<std::path::PathBuf> {
    let scratch = req["scratch_root"]
        .as_str()
        .map(Path::new)
        .filter(|p| {
            p.is_absolute() && !paths::normalized(p).starts_with(paths::normalized(store.root()))
        })
        .ok_or_else(|| Error::new("缺少有效的临时交付目录"))?;
    DeliveryStore::new(scratch).validated_task_folder(&task.id)
}

fn finish_batch(store: &DeliveryStore, task: &mut DeliveryTask, req: &Value) -> Result<()> {
    let files = &req["report_data"]["files"];
    task.cancelled = req["cancelled"] == true;
    task.processing_counts = Some(parse(
        &batch_outcome::request(&json!({
            "files":files,"counts":req["counts"],"cancelled":task.cancelled
        }))["counts"],
    )?);
    for record in [&mut task.original_export, &mut task.original_staging]
        .into_iter()
        .flatten()
    {
        record.request = encode(&file_export::filter_originals_request(
            file_export::system(),
            &json!({
                "request":decode(&record.request)?,"files":files
            }),
        )?)?;
    }
    // Preserve the usual single collection pass. If one recorded output is
    // damaged, isolate it so other successful conversions can still deliver.
    match delivery_store::collect(req) {
        Ok(results) => task.results = results,
        Err(error) => {
            task.preparation_error = Some(error.0);
            let mut seen = HashSet::new();
            let mut single = req.clone();
            for file in batch_outcome::files(files) {
                single["report_data"]["files"] = json!([file]);
                if let Ok(results) = delivery_store::collect(&single) {
                    task.results
                        .extend(results.into_iter().filter(|r| seen.insert(r.key.clone())));
                }
            }
        }
    }
    store.save_task(task)
}

fn update_record(record: &mut FileExportRecord, state: &Value) -> Result<()> {
    record.counts = parse(&state["counts"])?;
    record.report = Some(encode(&state["report"])?);
    record.state = state["state"].as_str().unwrap_or_default().into();
    Ok(())
}

fn run_export(
    native: &dyn Native,
    events: &dyn Events,
    token: &StopToken,
    record: &mut FileExportRecord,
    export_request: &Value,
    checkpoint: impl FnOnce(&FileExportRecord) -> Result<()>,
) -> Result<Value> {
    record.detail = None;
    let planned = export::plan(native, token, export_request)?;
    let plans = &planned["plans"];
    let rejected = &planned["files"];
    record.plans = Some(encode(plans)?);
    update_record(
        record,
        &file_export::planned(file_export::system(), &json!(record.kind), rejected),
    )?;
    checkpoint(record)?;
    let gate = file_export::gate(
        token.is_cancelled(),
        planned["cancelled"] == true,
        plans.as_array().map_or(0, |a| a.len() as u64),
        rejected,
    );
    if gate["export"] != true {
        record.state = gate["state"].as_str().unwrap_or_default().into();
        return Ok(planned);
    }
    let result = export::run(
        events,
        token,
        &json!({
            "kind":record.kind,"output":record.output,"plans":plans,
            "existing_output":gate["existing_output"],
            "ask_existing_output":export_request["library_originals"] != true
        }),
    )?;
    let finished = file_export::finished(
        &json!(record.counts),
        rejected,
        &result,
        token.is_cancelled(),
    );
    update_record(record, &finished)?;
    Ok(planned)
}

fn interrupt(record: &mut FileExportRecord, token: &StopToken, error: Option<Error>) {
    record.state = file_export::interrupted(error.is_none(), token.is_cancelled()).into();
    record.detail = error.map(|e| e.0);
}

fn folder_export(
    native: &dyn Native,
    events: &dyn Events,
    token: &StopToken,
    store: &DeliveryStore,
    task: &mut DeliveryTask,
    result: bool,
) -> Result<()> {
    let select = |task: &mut DeliveryTask, record| {
        if result {
            task.result_export = record;
        } else {
            task.original_export = record;
        }
    };
    let Some(mut record) = (if result {
        task.result_export.clone()
    } else {
        task.original_export.clone()
    }) else {
        return Ok(());
    };
    if token.is_cancelled() {
        interrupt(&mut record, token, None);
    } else {
        let ran = decode(&record.request).and_then(|request| {
            run_export(native, events, token, &mut record, &request, |r| {
                select(task, Some(r.clone()));
                store.save_task(task)
            })
        });
        if let Err(error) = ran {
            interrupt(&mut record, token, Some(error));
        }
    }
    select(task, Some(record));
    store.save_task(task)
}

fn original_file(plan: &Value, row: &Value, item: &Value) -> Result<DeliveredFile> {
    let source = parse::<String>(&row["source"])?;
    let folder = parse::<String>(&row["output"])?;
    let resources = parse::<Vec<Value>>(&plan["resources"])?;
    let still = paths::normalized(Path::new(&source));
    let mut files = Vec::new();
    let mut hashes = BTreeMap::new();
    for resource in &resources {
        let name = parse::<String>(&resource["name"])?;
        let path = Path::new(&folder).join(name).to_string_lossy().into_owned();
        hashes.insert(path.clone(), parse::<String>(&resource["sha256"])?);
        if resource["path"].as_str() == still.to_str() {
            files.insert(0, path);
        } else {
            files.push(path);
        }
    }
    let origin: Option<LibraryOrigin> = parse(&item["origin"])?;
    let payload = files.iter().map(|path| &hashes[path]).collect::<Vec<_>>();
    let identity = origin
        .as_ref()
        .map(|o| json!([o.asset_id, o.version, o.edited]));
    let key =
        crate::sha256_hex(encode(&json!(["unchanged-delivery-v1", identity, payload]))?.as_bytes());
    let file = parse::<DeliveredFile>(
        &json!({"source":source,"folder":folder,"files":files,"hashes":hashes,
        "key":key,"origin":origin,"standaloneHDR":files.len()==1,"unchanged":true}),
    )?;
    Ok(file)
}

fn source_key(source: &Value) -> std::path::PathBuf {
    paths::normalized(Path::new(source.as_str().unwrap_or_default()))
}

fn stage_originals(
    native: &dyn Native,
    events: &dyn Events,
    token: &StopToken,
    store: &DeliveryStore,
    task: &mut DeliveryTask,
) -> Result<()> {
    let Some(mut record) = task.original_staging.clone() else {
        return Ok(());
    };
    if token.is_cancelled() {
        interrupt(&mut record, token, None);
    } else {
        let result = (|| -> Result<()> {
            let mut request = decode(&record.request)?;
            let items = parse::<Vec<Value>>(&request["items"])?;
            let staged: HashSet<_> = task
                .original_results
                .iter()
                .map(|f| paths::normalized(Path::new(&f.source)))
                .collect();
            request["items"] = json!(items
                .iter()
                .filter(|i| !staged.contains(&source_key(&i["source"])))
                .collect::<Vec<_>>());
            let planned = run_export(native, events, token, &mut record, &request, |r| {
                task.original_staging = Some(r.clone());
                store.save_task(task)
            })?;
            let plans: BTreeMap<_, _> = planned["plans"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| (p["source"].as_str(), p))
                .collect();
            let items: BTreeMap<_, _> = items.iter().map(|i| (i["source"].as_str(), i)).collect();
            let mut report = decode(record.report.as_deref().unwrap_or_default())?;
            let current = report["files"]
                .as_array_mut()
                .ok_or_else(|| Error::new("原片交付报告无效"))?;
            for row in current
                .iter()
                .filter(|r| matches!(r["status"].as_str(), Some("copied" | "resumed")))
            {
                let source = row["source"].as_str();
                task.original_results
                    .push(original_file(plans[&source], row, items[&source])?);
            }
            current.extend(task.original_results.iter().filter(|f| staged.contains(&paths::normalized(Path::new(&f.source)))).map(|f|
                json!({"source":f.source,"status":"resumed","output":f.folder,"detail":"复用已准备的原片资源"})));
            *record.counts.entry("resumed".into()).or_default() += staged.len() as i64;
            report["counts"] = json!(record.counts);
            record.report = Some(encode(&report)?);
            if record.state == file_export::STATE_NOTHING_PENDING
                && !task.original_results.is_empty()
            {
                record.state = file_export::STATE_DONE.into();
            }
            Ok(())
        })();
        if let Err(error) = result {
            interrupt(&mut record, token, Some(error));
        }
    }
    task.original_staging = Some(record);
    store.save_task(task)
}

fn record_view(record: &FileExportRecord, staging: bool) -> Value {
    file_export::view(
        file_export::system(),
        if staging {
            "original-staging"
        } else {
            &record.kind
        },
        &json!(record.counts),
        &record.state,
        &record
            .report
            .as_deref()
            .and_then(|r| decode(r).ok())
            .unwrap_or_default(),
    )
}

pub(super) fn task_view(task: &DeliveryTask) -> Value {
    let direction = task.settings["direction"].as_str().unwrap_or("to-apple");
    let android = settings::exports_android(direction);
    let stage_pending = task
        .original_staging
        .as_ref()
        .is_some_and(|record| record.state != file_export::STATE_NOTHING_PENDING);
    let has_photos = !task.original_results.is_empty()
        || (!task.results.is_empty() && task.settings["exportMode"] != "auxiliary-only");
    let retry = if android && (task.can_share() || stage_pending) {
        "share"
    } else if !android && (has_photos || stage_pending) {
        "photos"
    } else {
        "none"
    };
    let automatic = if settings::imports_photos(destination(task)) && has_photos {
        "photos"
    } else if settings::shares(destination(task)) && task.can_share() {
        "share"
    } else {
        "none"
    };
    let automatic = if task.cancelled { "none" } else { automatic };
    let mut summary = format!("生成结果：{}", task.result_summary());
    let processing = task.processing_summary();
    if !processing.is_empty() {
        summary += &format!("；{processing}");
    }
    let mut failed = i64::from(task.preparation_error.is_some());
    for (record, staging) in [
        (&task.original_export, false),
        (&task.original_staging, true),
    ] {
        let Some(record) = record else {
            continue;
        };
        summary += "；";
        summary += record_view(record, staging)["summary"]
            .as_str()
            .unwrap_or_default();
        failed += record.counts.get("failed").copied().unwrap_or(0);
        if let Some(detail) = &record.detail {
            summary += &format!("；{detail}");
            failed += 1;
        }
    }
    json!({"retry":retry,"automatic":automatic,"summary":summary,"failed":failed})
}

fn photos_items(task: &DeliveryTask) -> Vec<&DeliveredFile> {
    let mut seen = HashSet::new();
    task.results
        .iter()
        .chain(&task.original_results)
        .filter(|f| seen.insert(&f.key))
        .collect()
}

fn photos_resources(
    native: &dyn Native,
    events: &dyn Events,
    token: &StopToken,
    file: &DeliveredFile,
    candidates: bool,
    create: bool,
) -> Result<Value> {
    let standalone = file.files.len() == 1
        && (file.standalone_hdr == Some(true) || candidates || file.unchanged);
    if !standalone && file.files.len() != 2 {
        return failure("缺少完整实况配对");
    }
    if !standalone {
        request::handle(
            native,
            events,
            token,
            &json!({"mode":"audio-check","input":file.files[1]}),
        )?;
    }
    if create {
        file.verify()?;
        if !standalone {
            let pair = request::handle(
                native,
                events,
                token,
                &json!({"mode":"android-pair","input":file.files[0]}),
            )?;
            if source_key(&pair["movie"]) != paths::normalized(Path::new(&file.files[1])) {
                return failure("配对视频不匹配");
            }
        }
        if !file.unchanged || !standalone {
            request::handle(
                native,
                events,
                token,
                &json!({"mode":"still-check","input":file.files[0]}),
            )?;
        }
    }
    Ok(json!({"standalone":standalone}))
}

fn photos_report(
    store: &DeliveryStore,
    task: &mut DeliveryTask,
    token: &StopToken,
    req: &Value,
) -> Result<()> {
    let records = store.records();
    let mut details: Vec<String> = photos_items(task)
        .iter()
        .filter(|f| f.burst.is_some())
        .filter_map(|f| records.get(&f.key))
        .map(|r| r.message.clone())
        .filter(|m| !m.is_empty())
        .collect();
    let imported = parse::<HashSet<String>>(&req["imported"])?;
    let existing = parse::<HashSet<String>>(&req["existing"])?;
    let failures = parse::<BTreeMap<String, String>>(&req["failures"])?;
    let mut files = Vec::new();
    if let Some(record) = &task.original_staging {
        if let Some(detail) = &record.detail {
            details.push(detail.clone());
        }
        if let Some(report) = record.report.as_deref().and_then(|r| decode(r).ok()) {
            files.extend(
                report["files"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|f| f["status"] == "failed")
                    .cloned(),
            );
        }
    }
    let rejected_originals = files.len();
    let staging_failures = rejected_originals
        + usize::from(
            task.original_staging
                .as_ref()
                .is_some_and(|r| r.detail.is_some()),
        );
    for file in &task.original_results {
        let (status, detail) = if imported.contains(&file.key) || existing.contains(&file.key) {
            ("copied", "已保留原片并确认加入相册")
        } else if let Some(detail) = failures.get(&file.key) {
            ("failed", detail.as_str())
        } else {
            ("skipped", "尚未确认加入相册")
        };
        files.push(json!({"source":file.source,"status":status,"detail":detail}));
    }
    let mut summary = format!(
        "入库新增 {} · 已有 {} · 未完成 {}",
        imported.len(),
        existing.len(),
        failures.len() + staging_failures
    );
    if token.is_cancelled() {
        summary += " · 已停止";
    }
    let display_failure = |source: &str, detail: &str| {
        format!(
            "{}：{detail}",
            Path::new(source)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        )
    };
    details.extend(photos_items(task).into_iter().filter_map(|file| {
        failures
            .get(&file.key)
            .map(|detail| display_failure(&file.source, detail))
    }));
    details.extend(
        files
            .iter()
            .take(rejected_originals)
            .filter(|f| f["status"] == "failed")
            .map(|f| {
                display_failure(
                    f["source"].as_str().unwrap_or_default(),
                    f["detail"].as_str().unwrap_or_default(),
                )
            }),
    );
    for detail in details {
        summary += &format!("\n{detail}");
    }
    task.import_summary = summary;
    task.library_original_report = Some(encode(&json!({"files":files,"target":"photos"}))?);
    if task.record_history.is_some()
        && !token.is_cancelled()
        && staging_failures == 0
        && task
            .original_staging
            .as_ref()
            .is_some_and(|r| r.state == file_export::STATE_DONE)
        && task
            .original_results
            .iter()
            .all(|f| imported.contains(&f.key) || existing.contains(&f.key))
    {
        let folder = if task.keeps_history() {
            store.validated_task_folder(&task.id)
        } else {
            scratch_task_folder(store, task, req)
        };
        if let Ok(folder) = folder {
            let staging = folder.join("Unmodified");
            if task
                .original_staging
                .as_ref()
                .is_some_and(|r| Path::new(&r.output) == staging)
                && std::fs::remove_dir_all(&staging).is_ok()
            {
                task.original_staging = None;
                task.original_results.clear();
            }
        }
    }
    store.save_task(task)
}

fn results_request(results: &[DeliveredFile], data_files: &Value) -> Result<Value> {
    let mut scopes = HashSet::new();
    let mut items = Vec::new();
    for result in results {
        let verification = result.verification.as_deref().map(decode).transpose()?;
        let scope = verification
            .as_ref()
            .and_then(|v| v["flat_namespace"].as_str())
            .unwrap_or_default();
        if scopes.insert((
            paths::normalized(Path::new(&result.folder)),
            scope.to_owned(),
        )) {
            items.push(json!({"source":result.folder,"verification":verification}));
        }
    }
    Ok(json!({"mode":"export-plan","kind":"results","export_data_files":data_files,"items":items}))
}

pub(super) fn handle(
    native: &dyn Native,
    events: &dyn Events,
    token: &StopToken,
    req: &Value,
) -> Result<Value> {
    let action = req["action"].as_str().unwrap_or_default();
    match action {
        "photos-resources" => {
            return photos_resources(
                native,
                events,
                token,
                &parse(&req["file"])?,
                req["candidates"] == true,
                req["create"] == true,
            )
        }
        "results-request" => {
            return results_request(
                &parse::<Vec<DeliveredFile>>(&req["results"])?,
                &req["export_data_files"],
            )
        }
        _ => {}
    }
    let mut task: DeliveryTask = parse(&req["task"])?;
    if action == "task-view" {
        return Ok(task_view(&task));
    }
    if action == "photos-items" {
        return Ok(json!({"files":photos_items(&task)}));
    }
    let store = DeliveryStore::new(
        req["root"]
            .as_str()
            .ok_or_else(|| Error::new("缺少交付记录目录"))?,
    );
    match action {
        "initialize" => initialize(&store, &mut task, req)?,
        "finish-batch" => finish_batch(&store, &mut task, req)?,
        "deliver" => {
            folder_export(native, events, token, &store, &mut task, false)?;
            stage_originals(native, events, token, &store, &mut task)?;
        }
        "retry-result-export" => folder_export(native, events, token, &store, &mut task, true)?,
        "retry-original-export" => folder_export(native, events, token, &store, &mut task, false)?,
        "retry-staging" => stage_originals(native, events, token, &store, &mut task)?,
        "export-results" => {
            let output = parse::<String>(&req["output"])?;
            let request = results_request(&task.results, &req["export_data_files"])?;
            task.result_export = Some(export_record("results", output, &request)?);
            folder_export(native, events, token, &store, &mut task, true)?;
        }
        "photos-report" => photos_report(&store, &mut task, token, req)?,
        _ => return failure("未知交付操作"),
    }
    Ok(json!({"task":task}))
}
