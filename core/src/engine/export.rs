//! Verified copies of frozen originals and complete conversion results.
//! Uses the existing transaction and host event boundary; no alternate queue.
use super::{
    batch::{ExistingOutput, Progress},
    failure, folder_export,
    identity::SourceVersion,
    io_error,
    live::pairing::{pair_media, PairIndex},
    output, paths,
    request::{self, Events},
    Native, StopToken,
};
use crate::{Error, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    io::{Read, Write},
    path::{Path, PathBuf},
};

mod job;
pub use job::OriginalExportJob;

const REVISION: &str = "verified-export-2";
const RECEIPT: &str = ".momentstays-export.json";
const MAX_FILES: usize = 4096;

fn check(token: &StopToken) -> Result<()> {
    if token.is_cancelled() {
        failure("已停止；未发布当前导出")
    } else {
        Ok(())
    }
}
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .ok_or_else(|| Error::new(format!("导出缺少 {key}")))
}
fn safe_name(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains(['/', '\\', '\0'])
}
fn version(v: SourceVersion) -> Value {
    json!({"device":v.device,"inode":v.inode,"size":v.size,
        "modified_ns":v.modified_ns.to_string(),"changed_ns":v.changed_ns.to_string()})
}
// Copy and hash with bounded memory, cooperative cancellation and no source writes.
fn stream(source: &Path, target: Option<&Path>, token: &StopToken) -> Result<String> {
    check(token)?;
    let mut input = std::fs::File::open(source).map_err(|e| io_error(source, e))?;
    let mut output = match target {
        Some(p) => Some(
            std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(p)
                .map_err(|e| io_error(p, e))?,
        ),
        None => None,
    };
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        check(token)?;
        let n = input.read(&mut buffer).map_err(|e| io_error(source, e))?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        if let Some(out) = output.as_mut() {
            out.write_all(&buffer[..n])
                .map_err(|e| Error::new(e.to_string()))?;
        }
    }
    if let Some(out) = output {
        out.sync_all().map_err(|e| Error::new(e.to_string()))?;
    }
    Ok(crate::hex(&hash.finalize()))
}
fn snapshot(source: &Path, token: &StopToken) -> Result<Value> {
    let before =
        SourceVersion::read(source).ok_or_else(|| Error::new("导出资源不是普通文件或不可读取"))?;
    let hash = stream(source, None, token)?;
    if SourceVersion::read(source) != Some(before) {
        return failure("原片或结果在检查期间变化，请重新检查");
    }
    snapshot_with_hash(source, before, hash)
}
fn snapshot_with_hash(source: &Path, before: SourceVersion, hash: String) -> Result<Value> {
    let name = paths::file_name(source);
    if !safe_name(&name) || name == RECEIPT {
        return failure("导出资源名称无效或保留名称冲突");
    }
    Ok(
        json!({"path":paths::json(&paths::normalized(source)),"name":name,"version":version(before),"sha256":hash}),
    )
}
fn resources(v: &Value) -> Result<&Vec<Value>> {
    v["resources"]
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= MAX_FILES)
        .ok_or_else(|| Error::new("导出资源清单无效"))
}
fn fingerprint(plan: &Value) -> String {
    let mut p = plan.clone();
    p.as_object_mut().map(|o| o.remove("signature"));
    crate::sha256_hex(super::sorted(&p).to_string().as_bytes())
}
fn inventory(folder: &Path) -> Result<Vec<PathBuf>> {
    if SourceVersion::read_directory(folder).is_none() {
        return failure("转换结果不是可读取的普通目录");
    }
    let mut files = Vec::new();
    for e in std::fs::read_dir(folder).map_err(|e| io_error(folder, e))? {
        let e = e.map_err(|e| io_error(folder, e))?;
        if files.len() >= MAX_FILES {
            return failure("结果资源数量超过安全上限");
        }
        if !e.file_type().map_err(|e| io_error(folder, e))?.is_file() {
            return failure("结果包含目录或符号链接，未导出不可信资源");
        }
        if e.file_name() == RECEIPT {
            continue;
        }
        files.push(e.path());
    }
    files.sort();
    Ok(files)
}
fn validate_resources(plan: &Value, token: &StopToken, verify_original_hashes: bool) -> Result<()> {
    let originals = plan["kind"] == "originals";
    if originals {
        for c in plan["original_checks"]
            .as_array()
            .ok_or_else(|| Error::new("缺少原片资源范围记录"))?
        {
            if SourceVersion::read_directory(Path::new(text(c, "directory")?))
                .map(version)
                .as_ref()
                != Some(&c["directory_version"])
            {
                return failure("来源成员范围发生变化，请重新检查");
            }
        }
    }
    let mut names = HashSet::new();
    for r in resources(plan)? {
        let name = text(r, "name")?;
        if !safe_name(name) || name == RECEIPT || !names.insert(name.to_lowercase()) {
            return failure("导出文件名重复或不安全");
        }
        check(token)?;
        let p = Path::new(text(r, "path")?);
        let expected = text(r, "sha256")?;
        if SourceVersion::read(p).map(version).as_ref() != Some(&r["version"])
            || ((!originals || verify_original_hashes) && stream(p, None, token)? != expected)
        {
            return failure("来源已变化或资源缺失，导出确认已失效");
        }
    }
    if plan["kind"] == "results" {
        let folder = Path::new(text(plan, "source")?);
        let current: HashSet<_> = result_files(
            folder,
            &plan["verification"],
            plan["folder_export"] == true,
            plan["export_data_files"] == true,
        )?
        .into_iter()
        .map(|p| paths::normalized(&p))
        .collect();
        let expected: HashSet<_> = resources(plan)?
            .iter()
            .map(|r| PathBuf::from(r["path"].as_str().unwrap_or("")))
            .collect();
        if current != expected {
            return failure("结果资源范围已变化，请重新检查");
        }
        output::verify_manifest(folder, &plan["verification"])?;
    }
    Ok(())
}
fn image_bytes(source: &Path, before: SourceVersion, token: &StopToken) -> Result<Vec<u8>> {
    let mut input = std::fs::File::open(source).map_err(|e| io_error(source, e))?;
    let mut bytes = vec![0; before.size as usize];
    for chunk in bytes.chunks_mut(1 << 20) {
        check(token)?;
        input.read_exact(chunk).map_err(|e| io_error(source, e))?;
    }
    if SourceVersion::read(source) != Some(before) {
        return failure("原片在检查期间变化");
    }
    Ok(bytes)
}
#[derive(Default)]
struct OriginalPairing {
    index: PairIndex,
    checked_directories: BTreeMap<PathBuf, SourceVersion>,
}

impl OriginalPairing {
    fn check_directory(
        &mut self,
        parent: &Path,
        before: SourceVersion,
        token: &StopToken,
    ) -> Result<()> {
        if let Some(previous) = self.checked_directories.get(parent) {
            return if *previous == before {
                Ok(())
            } else {
                failure("配对范围发生变化")
            };
        }
        let mut total = 0u64;
        for (index, entry) in std::fs::read_dir(parent)
            .map_err(|e| io_error(parent, e))?
            .enumerate()
        {
            check(token)?;
            let path = entry.map_err(|e| io_error(parent, e))?.path();
            if index >= 100_000 {
                return failure("配对目录过大，请缩小来源范围");
            }
            if ["mov", "mp4"].contains(&paths::extension(&path).as_str()) {
                let version = SourceVersion::read(&path)
                    .ok_or_else(|| Error::new("配对候选不可读取或为符号链接"))?;
                total = total.saturating_add(version.size);
                if total > 512 << 20 {
                    return failure("配对视频检查超过安全上限，请隔离完整配对后重试");
                }
            }
        }
        self.checked_directories
            .insert(parent.to_path_buf(), before);
        Ok(())
    }
}

fn hash_bytes(bytes: &[u8], token: &StopToken) -> Result<String> {
    let mut hash = Sha256::new();
    for chunk in bytes.chunks(1 << 20) {
        check(token)?;
        hash.update(chunk);
    }
    Ok(crate::hex(&hash.finalize()))
}

type OriginalResources = (Value, Vec<PathBuf>, Value);

enum OriginalCheck<'a> {
    Full(&'a mut OriginalPairing),
    Independent { budget: u64 },
}

fn original_resources(
    native: &dyn Native,
    item: &Value,
    direction: &str,
    token: &StopToken,
    mode: OriginalCheck<'_>,
    for_library: bool,
) -> Result<Option<OriginalResources>> {
    let source = Path::new(text(item, "source")?);
    let row = request::row_from_json(&item["scan_row"])
        .ok_or_else(|| Error::new("原样导出缺少冻结扫描记录"))?;
    let Some(before) = row
        .version
        .filter(|v| Some(*v) == SourceVersion::read(source))
    else {
        return failure("原片扫描版本已失效，请重新扫描");
    };
    if paths::normalized(&row.source) != paths::normalized(source) {
        return failure("原片扫描版本已失效，请重新扫描");
    }
    if !paths::PHOTO_EXTENSIONS.contains(&paths::extension(source).as_str()) {
        return failure("原样导出仅接受已选照片资源");
    }
    if !matches!(item["source_kind"].as_str(), Some("local" | "photos")) {
        return failure("原样导出缺少来源类型");
    }
    if !for_library && item["source_kind"] == "photos" && !row.is_motion {
        return failure("系统图库静态照片不在本轮原样导出范围");
    }
    if before.size > super::burst::MAX_IMAGE {
        return failure("原片检查超过 256 MiB 安全上限");
    }
    check(token)?;
    let (pairing, budget) = match mode {
        OriginalCheck::Full(pairing) => (Some(pairing), None),
        OriginalCheck::Independent { budget } => {
            // Admit only standalone JPEGs whose compressed and decoded
            // working sets fit the worker reservation. Everything else
            // goes through the same checks serially after the workers join.
            if !matches!(paths::extension(source).as_str(), "jpg" | "jpeg")
                || before.size.saturating_mul(2) + (32 << 20) > budget
            {
                return Ok(None);
            }
            (None, Some(budget))
        }
    };
    let parent = source.parent().ok_or_else(|| Error::new("原片路径无效"))?;
    let dir_before =
        SourceVersion::read_directory(parent).ok_or_else(|| Error::new("来源目录不可读取"))?;
    let bytes = image_bytes(source, before, token)?;
    let apple_id = crate::live::still_content_identifier(&bytes).ok().flatten();
    let apple = apple_id.is_some() || (direction == "to-android" && row.is_motion);
    if let Some(budget) = budget {
        let mut decoder = jpeg_decoder::Decoder::new(bytes.as_slice());
        let info = decoder.read_info().ok().and_then(|()| decoder.info());
        if apple
            || !info.is_some_and(|info| {
                let pixels = u64::from(info.width) * u64::from(info.height);
                // Covers progressive coefficient buffers and decoded pixels,
                // plus compressed bytes and fixed overhead.
                before.size.saturating_mul(2) + pixels * 16 + (32 << 20) <= budget
            })
        {
            return Ok(None);
        }
    }
    let primary = snapshot_with_hash(source, before, hash_bytes(&bytes, token)?)?;
    let mut frozen = vec![primary];
    if native.image_decodes(&bytes) == Some(false) {
        return failure("原片图像无法完整解码，未原样导出");
    }
    check(token)?;
    let mut files = vec![source.to_path_buf()];
    if apple {
        let pairing = pairing.expect("Apple pairs are checked serially");
        pairing.check_directory(parent, dir_before, token)?;
        let (pair, bytes, before) = pair_media(source, &bytes, "auto", &pairing.index, token)?;
        let before = before.ok_or_else(|| Error::new("配对范围发生变化"))?;
        let hash = hash_bytes(&bytes, token)?;
        if SourceVersion::read(&pair.movie) != Some(before) {
            return failure("配对范围发生变化");
        }
        frozen.push(snapshot_with_hash(&pair.movie, before, hash)?);
        files.push(pair.movie);
    } else {
        let motion = crate::format::parse(&bytes).is_ok() || super::manual::parse(&bytes).is_ok();
        let complete = crate::scan::confirmed_static(&bytes) || motion;
        if !complete || (row.is_motion && !motion) {
            return failure("无法证明原片资源完整，未将未知或损坏照片算作原样导出");
        }
    }
    if row.version != SourceVersion::read(source) {
        return failure("原片在检查期间变化");
    }
    let burst = super::burst::inspect(source, &bytes);
    if SourceVersion::read_directory(parent) != Some(dir_before) {
        return failure("来源成员范围在检查期间变化");
    }
    Ok(Some((
        burst.unwrap_or(Value::Null),
        files,
        json!({"apple_live_photo":apple,"resources":frozen,"directory":paths::json(&paths::normalized(parent)),"directory_version":version(dir_before)}),
    )))
}

fn result_files(
    folder: &Path,
    verification: &Value,
    folder_export: bool,
    data: bool,
) -> Result<Vec<PathBuf>> {
    let flat = verification["flat_namespace"].is_string();
    if !flat && (!folder_export || data) {
        let mut files = inventory(folder)?;
        if folder_export
            && verification["output_files"]
                .as_object()
                .is_some_and(|names| !(names.contains_key("still") && names.contains_key("video")))
        {
            // A flat results export writes a new manifest with published names.
            files.retain(|path| paths::file_name(path) != output::MANIFEST);
        }
        return Ok(files);
    }
    // Older packages can omit the names map. Verification still gives the
    // exact file names through its hash keys.
    let archives: HashSet<_> = verification["output_files"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(role, _)| folder_export::archive(role))
        .filter_map(|(_, value)| value.as_str())
        .collect();
    let hashes = verification["output_sha256"]
        .as_object()
        .ok_or_else(|| Error::new("结果资源清单无效"))?;
    Ok(hashes
        .keys()
        .filter(|name| data || !archives.contains(name.as_str()))
        .map(|name| folder.join(name))
        .collect())
}

/// Freeze complete resources and hashes; no output directory is written.
pub fn plan(native: &dyn Native, token: &StopToken, req: &Value) -> Result<Value> {
    plan_with_events(native, &request::NoEvents, token, req)
}

fn plan_with_events(
    native: &dyn Native,
    events: &dyn Events,
    token: &StopToken,
    req: &Value,
) -> Result<Value> {
    let kind = text(req, "kind")?;
    if !["originals", "results"].contains(&kind) {
        return failure("未知导出类型");
    }
    let items = req["items"]
        .as_array()
        .filter(|a| a.len() <= 100_000)
        .ok_or_else(|| Error::new("导出范围无效"))?;
    let for_library = kind == "originals" && req["library_originals"] == true;
    let folder_export = req["folder_export"].as_bool().unwrap_or(true);
    let data = req["export_data_files"].as_bool().unwrap_or(!folder_export);
    let direction = req["direction"].as_str().unwrap_or("to-apple");
    let mut units: BTreeMap<String, Vec<(Value, Vec<PathBuf>)>> = BTreeMap::new();
    let mut failures = Vec::new();
    let mut seen = HashSet::new();
    let mut items_to_check = Vec::new();
    for item in items {
        if token.is_cancelled() {
            break;
        }
        let source = item["source"].as_str().unwrap_or("");
        let normalized = paths::normalized(Path::new(source));
        let scope = item["verification"]["flat_namespace"]
            .as_str()
            .unwrap_or("");
        if seen.insert((normalized.clone(), scope)) {
            items_to_check.push((item, normalized));
        }
    }
    let mut pairing = OriginalPairing::default();
    let originals = kind == "originals";
    let mut progress = Progress {
        index: 0,
        total: items_to_check.len(),
        relative: String::new(),
        status: String::new(),
        detail: String::new(),
    };
    if originals && !items_to_check.is_empty() && !token.is_cancelled() {
        events.export_progress(request::ExportPhase::Preflight, &progress);
    }
    let mut checked = Vec::new();
    let mut advance = |source: &str| {
        progress.index += 1;
        source.clone_into(&mut progress.relative);
        events.export_progress(request::ExportPhase::Preflight, &progress);
    };
    if cfg!(all(target_os = "linux", feature = "linux-native"))
        && originals
        && !for_library
        && direction != "to-android"
    {
        // Restrict concurrency to the measured Linux JPEG path. Complex HEIF
        // items and Live Photo pairing stay ordered and exclusive.
        let workers = crate::engine::decisions::scheduling::worker_limit_for(
            false,
            true,
            &crate::engine::decisions::scheduling::Host::current(),
        );
        let indices: Vec<_> = items_to_check
            .iter()
            .enumerate()
            .filter(|(_, (_, path))| matches!(paths::extension(path).as_str(), "jpg" | "jpeg"))
            .map(|(index, _)| index)
            .collect();
        if workers > 1 && indices.len() > 1 {
            let budget = crate::platform::memory_budget().min(512 << 20);
            let per_worker = budget / workers as u64;
            let costs = vec![per_worker; indices.len()];
            checked.resize_with(items_to_check.len(), || None);
            super::batch::perform_costs(
                &costs,
                budget,
                workers,
                token,
                |offset| {
                    original_resources(
                        native,
                        items_to_check[indices[offset]].0,
                        direction,
                        token,
                        OriginalCheck::Independent { budget: per_worker },
                        for_library,
                    )
                },
                |offset, result| {
                    if !token.is_cancelled() {
                        let index = indices[offset];
                        checked[index] = result.transpose();
                        if checked[index].is_some() {
                            advance(items_to_check[index].0["source"].as_str().unwrap_or(""));
                        }
                    }
                },
            );
        }
    }
    // Join results in request order. This also keeps group member order and
    // report precedence independent of codec completion order.
    for (index, (item, normalized)) in items_to_check.into_iter().enumerate() {
        if token.is_cancelled() && checked.is_empty() {
            break;
        }
        let source = item["source"].as_str().unwrap_or("");
        let ready = checked.get_mut(index).and_then(Option::take);
        let checked_in_parallel = ready.is_some();
        if token.is_cancelled() && !checked_in_parallel {
            continue;
        }
        let result = (|| -> Result<(String, Value, Vec<PathBuf>)> {
            if originals {
                let (burst, files, checks) = match ready {
                    Some(result) => result?,
                    None => original_resources(
                        native,
                        item,
                        direction,
                        token,
                        OriginalCheck::Full(&mut pairing),
                        for_library,
                    )?
                    .expect("serial preflight checks every supported original"),
                };
                let key = (!for_library)
                    .then(|| burst["group_id"].as_str())
                    .flatten()
                    .map(str::to_owned)
                    .unwrap_or_else(|| normalized.to_string_lossy().into_owned());
                Ok((key, checks, files))
            } else {
                let folder = Path::new(source);
                let m = if item["verification"].is_object() {
                    item["verification"].clone()
                } else {
                    output::verify(folder)?
                };
                output::verify_manifest(folder, &m)?;
                let files = result_files(folder, &m, folder_export, data)?;
                let scope = m["flat_namespace"].as_str().unwrap_or("");
                Ok((format!("{}{scope}", normalized.display()), m, files))
            }
        })();
        if token.is_cancelled() && !checked_in_parallel {
            continue;
        }
        match result {
            Ok((key, m, files)) => {
                let mut i = item.clone();
                i["verification"] = m;
                units.entry(key).or_default().push((i, files));
            }
            Err(e) => failures.push(json!({"source":source,"status":"failed","detail":e.0})),
        }
        if originals && !checked_in_parallel {
            advance(source);
        }
    }
    let mut plans = Vec::new();
    for (key, unit) in units {
        if token.is_cancelled() {
            break;
        }
        let sources: Vec<_> = unit.iter().map(|(i, _)| i["source"].clone()).collect();
        let made = (|| -> Result<Value> {
            let mut paths = Vec::new();
            let mut seen = HashSet::new();
            for (_, files) in &unit {
                for p in files {
                    if seen.insert(paths::normalized(p)) {
                        paths.push(p.clone());
                    }
                }
            }
            paths.sort();
            if paths.len() > MAX_FILES {
                return failure("原样导出组超过资源上限");
            }
            let mut resources = Vec::new();
            let mut names = HashSet::new();
            for p in paths {
                check(token)?;
                let r = if kind == "originals" {
                    unit.iter()
                        .flat_map(|(i, _)| {
                            i["verification"]["resources"]
                                .as_array()
                                .into_iter()
                                .flatten()
                        })
                        .find(|r| {
                            r["path"].as_str()
                                == Some(paths::normalized(&p).to_string_lossy().as_ref())
                        })
                        .cloned()
                        .ok_or_else(|| Error::new("原片冻结资源缺失"))?
                } else {
                    snapshot(&p, token)?
                };
                if !names.insert(text(&r, "name")?.to_lowercase()) {
                    return failure("同组原片文件名冲突，未覆盖或拆散资源");
                }
                resources.push(r);
            }
            let source = text(&unit[0].0, "source")?;
            let id = crate::sha256_hex(key.as_bytes());
            let name = if kind == "originals" {
                format!("{}-{}.originals", paths::stem(Path::new(source)), &id[..12])
            } else {
                let p = Path::new(source);
                let ext = paths::extension(p);
                format!(
                    "{}-{}{}",
                    paths::stem(p),
                    &id[..12],
                    if ext.is_empty() {
                        String::new()
                    } else {
                        format!(".{ext}")
                    }
                )
            };
            let photo_count = if kind == "originals" {
                sources.len()
            } else {
                unit[0].0["verification"]["burst"]["members"]
                    .as_array()
                    .map_or(1, |a| a.len().max(1))
            };
            let verification = &unit[0].0["verification"];
            let apple = if kind == "originals" {
                unit.iter()
                    .any(|(item, _)| item["verification"]["apple_live_photo"] == true)
            } else if let Some(names) = verification["output_files"].as_object() {
                names.contains_key("still") && names.contains_key("video")
            } else {
                true // Older verified packages with implicit still/video names.
            };
            let flat = folder_export && !apple;
            let namespace = folder_export::namespace(kind, &key);
            let output_names: Vec<_> = resources
                .iter()
                .filter_map(|r| r["name"].as_str())
                .map(|n| {
                    if flat {
                        folder_export::renamed(
                            &namespace,
                            verification["flat_namespace"].as_str(),
                            n,
                        )
                    } else {
                        n.to_owned()
                    }
                })
                .collect();
            let data_file = data.then(|| {
                if !flat {
                    RECEIPT.to_owned()
                } else if kind == "results" {
                    folder_export::name(&namespace, output::MANIFEST)
                } else {
                    folder_export::name(&namespace, RECEIPT.trim_start_matches('.'))
                }
            });
            let mut p = json!({"folder_export":folder_export,"export_data_files":data,"flat":flat,
                "flat_namespace":if flat {Some(namespace)} else {None},"output_names":output_names,"data_file":data_file,
                "photo_count":photo_count,"revision":REVISION,"kind":kind,"source":source,"sources":sources,"target_name":if flat { &output_names[0] } else { &name },"resources":resources,"verification":unit[0].0["verification"]});
            if kind == "originals" {
                p["original_checks"] = json!(unit
                    .iter()
                    .map(|(i, _)| i["verification"].clone())
                    .collect::<Vec<_>>());
                p["verification"] = Value::Null;
            }
            validate_resources(&p, token, false)?;
            p["signature"] = json!(fingerprint(&p));
            Ok(p)
        })();
        if token.is_cancelled() {
            break;
        }
        match made {
            Ok(p) => plans.push(p),
            Err(e) => {
                for source in sources {
                    failures.push(json!({"source":source,"status":"failed","detail":e.0}));
                }
            }
        }
    }
    Ok(json!({"kind":kind,"plans":plans,"files":failures,"cancelled":token.is_cancelled()}))
}

fn stage_resource(resource: &Value, staged: &Path, token: &StopToken) -> Result<()> {
    stage_resource_with_reflink(resource, staged, token, super::try_reflink)
}

fn stage_resource_with_reflink(
    resource: &Value,
    staged: &Path,
    token: &StopToken,
    reflink: impl FnOnce(&Path, &Path) -> std::io::Result<bool>,
) -> Result<()> {
    check(token)?;
    let input = Path::new(text(resource, "path")?);
    let expected_hash = text(resource, "sha256")?;
    let expected_ver = &resource["version"];
    let expected_size = expected_ver["size"].as_u64();

    if SourceVersion::read(input).map(version).as_ref() != Some(expected_ver) {
        return failure("复制期间来源变化，未发布导出");
    }

    match reflink(input, staged) {
        Ok(true) => {
            check(token)?;
            let src_unchanged =
                SourceVersion::read(input).map(version).as_ref() == Some(expected_ver);
            let dst_ok = SourceVersion::read(staged).is_some_and(|v| Some(v.size) == expected_size);
            if !src_unchanged || !dst_ok {
                return failure("复制期间来源变化，未发布导出");
            }
            Ok(())
        }
        Ok(false) => {
            if stream(input, Some(staged), token)? != expected_hash {
                return failure("复制期间来源变化，未发布导出");
            }
            if SourceVersion::read(input).map(version).as_ref() != Some(expected_ver) {
                return failure("复制期间来源变化，未发布导出");
            }
            Ok(())
        }
        Err(e) => Err(io_error(staged, e)),
    }
}

/// Lightweight post-staging check: verifies all source `SourceVersion`s and
/// directory versions are unchanged without redundantly re-hashing every
/// already-verified source file.
fn validate_versions_unchanged(plan: &Value, token: &StopToken) -> Result<()> {
    if plan["kind"] == "originals" {
        for c in plan["original_checks"]
            .as_array()
            .ok_or_else(|| Error::new("缺少原片资源范围记录"))?
        {
            if SourceVersion::read_directory(Path::new(text(c, "directory")?))
                .map(version)
                .as_ref()
                != Some(&c["directory_version"])
            {
                return failure("来源成员范围发生变化，请重新检查");
            }
        }
    }
    for r in resources(plan)? {
        check(token)?;
        let p = Path::new(text(r, "path")?);
        if SourceVersion::read(p).map(version).as_ref() != Some(&r["version"]) {
            return failure("来源已变化或资源缺失，导出确认已失效");
        }
    }
    if plan["kind"] == "results" {
        let folder = Path::new(text(plan, "source")?);
        let current: HashSet<_> = result_files(
            folder,
            &plan["verification"],
            plan["folder_export"] == true,
            plan["export_data_files"] == true,
        )?
        .into_iter()
        .map(|p| paths::normalized(&p))
        .collect();
        let expected: HashSet<_> = resources(plan)?
            .iter()
            .map(|r| PathBuf::from(r["path"].as_str().unwrap_or("")))
            .collect();
        if current != expected {
            return failure("结果资源范围已变化，请重新检查");
        }
    }
    Ok(())
}

/// Lightweight staged-folder inventory check for freshly staged copies:
/// verifies every expected file is present as a regular file with matching
/// size without re-reading and re-hashing files that were just verified.
fn verify_staged_inventory(folder: &Path, plan: &Value) -> Result<()> {
    let actual: HashSet<_> = inventory(folder)?
        .iter()
        .map(|p| paths::file_name(p))
        .collect();
    let expected: HashSet<_> = resources(plan)?
        .iter()
        .filter_map(|r| r["name"].as_str().map(str::to_owned))
        .collect();
    let matches = if plan["folder_export"] == true && plan["export_data_files"] == false {
        actual.is_superset(&expected)
    } else {
        actual == expected
    };
    if !matches {
        return failure("导出副本资源范围改变或附件缺失");
    }
    for r in resources(plan)? {
        let p = folder.join(text(r, "name")?);
        let expected_size = r["version"]["size"].as_u64();
        if SourceVersion::read(&p).is_none_or(|v| Some(v.size) != expected_size) {
            return failure("导出副本校验失败或附件缺失");
        }
    }
    Ok(())
}

fn verify_copy(folder: &Path, plan: &Value, token: &StopToken) -> Result<()> {
    let actual: HashSet<_> = inventory(folder)?
        .iter()
        .map(|p| paths::file_name(p))
        .collect();
    let expected: HashSet<_> = resources(plan)?
        .iter()
        .filter_map(|r| r["name"].as_str().map(str::to_owned))
        .collect();
    let matches = if plan["folder_export"] == true && plan["export_data_files"] == false {
        actual.is_superset(&expected)
    } else {
        actual == expected
    };
    if !matches {
        return failure("导出副本资源范围改变或附件缺失");
    }
    for r in resources(plan)? {
        let p = folder.join(text(r, "name")?);
        if SourceVersion::read(&p).is_none() || stream(&p, None, token)? != text(r, "sha256")? {
            return failure("导出副本校验失败或附件缺失");
        }
    }
    Ok(())
}
fn execute(
    events: &dyn Events,
    token: &StopToken,
    req: &Value,
    plan: &Value,
    root: &Path,
) -> Result<Value> {
    check(token)?;
    if plan["revision"] != REVISION
        || plan["kind"] != req["kind"]
        || text(plan, "signature")? != fingerprint(plan)
    {
        return failure("导出计划已变化，请重新检查");
    }
    let name = text(plan, "target_name")?;
    if !safe_name(name) {
        return failure("导出目标名称无效");
    }
    validate_resources(plan, token, false)?;
    let source = Path::new(text(plan, "source")?);
    let input_paths: Vec<_> = resources(plan)?
        .iter()
        .map(|r| PathBuf::from(r["path"].as_str().unwrap_or("")))
        .collect();
    paths::validate_output(&input_paths, root)?;
    let target = root.join(name);
    let decide = |target: &Path| {
        let choice = if req["ask_existing_output"] == true {
            events.existing_output(source, target)
        } else {
            None
        };
        choice
            .or_else(|| {
                req["existing_output"]
                    .as_str()
                    .and_then(ExistingOutput::parse)
            })
            .unwrap_or(ExistingOutput::Cancel)
    };
    if plan["flat"] == true {
        let stage = output::Stage::new(&target)?;
        let namespace = text(plan, "flat_namespace")?;
        let names = plan["output_names"]
            .as_array()
            .filter(|names| names.len() == input_paths.len())
            .ok_or_else(|| Error::new("导出文件名无效"))?;
        let mut files = Vec::new();
        for (resource, name) in resources(plan)?.iter().zip(names) {
            let name = name
                .as_str()
                .filter(|s| safe_name(s))
                .ok_or_else(|| Error::new("导出文件名无效"))?;
            let staged = stage.path().join(name);
            stage_resource(resource, &staged, token)?;
            let published = root.join(name);
            if paths::normalized(&published)
                == paths::normalized(Path::new(text(resource, "path")?))
            {
                return failure("导出目标与来源相同");
            }
            files.push((staged, published));
        }
        if plan["export_data_files"] == true {
            let results = plan["kind"] == "results";
            let name = text(plan, "data_file")?;
            if !safe_name(name) {
                return failure("导出文件名无效");
            }
            let staged = stage.path().join(name);
            if results {
                let mut verification =
                    folder_export::project(&plan["verification"], Some(namespace), true);
                verification["data_file"] = json!(name);
                output::verify_manifest(stage.path(), &verification)?;
                super::write_json(&verification, &staged)?;
            } else {
                super::write_json(plan, &staged)?;
            }
            files.push((staged, root.join(name)));
        }
        validate_versions_unchanged(plan, token)?;
        let status = folder_export::publish(&files, token, decide)?;
        let outputs: Vec<_> = files
            .iter()
            .map(|(_, output)| paths::json(output))
            .collect();
        return Ok(if status == "skipped" {
            json!({"status":status,"detail":"已有同名输出，按本次选择跳过"})
        } else {
            json!({"status":status,"output":outputs[0],"outputs":outputs,"detail":"完整资源已原样复制并校验"})
        });
    }
    let mut overwrite = false;
    if std::fs::symlink_metadata(&target).is_ok() {
        let policy = decide(&target);
        check(token)?;
        match policy {
            ExistingOutput::Cancel => {
                token.cancel();
                return failure("已停止导出");
            }
            ExistingOutput::Skip => {
                return Ok(json!({"status":"skipped","detail":"已有同名输出，按本次选择跳过"}))
            }
            ExistingOutput::Overwrite => {
                if SourceVersion::read_directory(&target).is_none() {
                    return failure("同名目标不是普通目录，未覆盖");
                }
                overwrite = true;
            }
            ExistingOutput::Resume => {
                if SourceVersion::read_directory(&target).is_none() {
                    return failure("已有导出不是普通目录，未复用");
                }
                if plan["export_data_files"] == true {
                    if SourceVersion::read(&target.join(RECEIPT)).is_none_or(|v| v.size > 16 << 20)
                    {
                        return failure("已有导出校验记录不可读或超过安全上限");
                    }
                    let receipt: Value =
                        serde_json::from_slice(&super::read(&target.join(RECEIPT))?)
                            .map_err(|_| Error::new("已有导出缺少有效校验记录"))?;
                    if receipt["signature"] != plan["signature"] {
                        return failure("已有导出与本次来源或范围不同，未复用");
                    }
                }
                verify_copy(&target, plan, token)?;
                validate_resources(plan, token, true)?;
                return Ok(
                    json!({"status":"resumed","output":paths::json(&target),"detail":"已校验并复用完整导出，未重新复制"}),
                );
            }
        }
    }
    let stage = output::Stage::new(&target)?;
    for r in resources(plan)? {
        let output = stage.path().join(text(r, "name")?);
        stage_resource(r, &output, token)?;
    }
    verify_staged_inventory(stage.path(), plan)?;
    validate_versions_unchanged(plan, token)?;
    if plan["export_data_files"] == true {
        super::write_json(plan, &stage.path().join(RECEIPT))?;
    }
    check(token)?;
    output::rename_dir(stage.path(), &target, overwrite).map_err(|e| io_error(&target, e))?;
    Ok(
        json!({"status":"copied","output":paths::json(&target),"detail":"完整资源已原样复制并校验；未计为转换成功"}),
    )
}

pub fn run(events: &dyn Events, token: &StopToken, req: &Value) -> Result<Value> {
    if !matches!(req["kind"].as_str(), Some("originals" | "results")) {
        return failure("未知导出类型");
    }
    let root = PathBuf::from(text(req, "output")?);
    if !root.is_absolute() {
        return failure("导出位置必须是绝对目录路径");
    }
    let plans = req["plans"]
        .as_array()
        .filter(|a| a.len() <= 100_000)
        .ok_or_else(|| Error::new("导出计划范围无效"))?;
    let mut files = Vec::new();
    let mut counts = BTreeMap::from([
        ("copied", 0usize),
        ("resumed", 0),
        ("skipped", 0),
        ("failed", 0),
    ]);
    let total: usize = plans
        .iter()
        .map(|p| {
            p["photo_count"]
                .as_u64()
                .filter(|n| (1..=MAX_FILES as u64).contains(n))
                .unwrap_or(1) as usize
        })
        .sum();
    let mut completed = 0;
    if total > 0 && !token.is_cancelled() {
        events.export_progress(
            request::ExportPhase::Copying,
            &Progress {
                index: 0,
                total,
                relative: String::new(),
                status: String::new(),
                detail: String::new(),
            },
        );
    }
    for plan in plans {
        if token.is_cancelled() {
            break;
        }
        let mut result = match execute(events, token, req, plan, &root) {
            Ok(v) => v,
            Err(e) => {
                if token.is_cancelled() {
                    break;
                }
                json!({"status":"failed","detail":e.0})
            }
        };
        result["source"] = plan["source"].clone();
        result["sources"] = plan["sources"].clone();
        let status = result["status"].as_str().unwrap_or("failed");
        let amount = plan["photo_count"]
            .as_u64()
            .filter(|n| (1..=MAX_FILES as u64).contains(n))
            .unwrap_or(1) as usize;
        if let Some(n) = counts.get_mut(status) {
            *n += amount;
        }
        completed += amount;
        events.export_progress(
            request::ExportPhase::Copying,
            &Progress {
                index: completed,
                total,
                relative: plan["source"].as_str().unwrap_or("").into(),
                status: status.into(),
                detail: result["detail"].as_str().unwrap_or("").into(),
            },
        );
        files.push(result);
    }
    Ok(
        json!({"counts":counts,"cancelled":token.is_cancelled(),"report_data":{"export_kind":req["kind"],"counts":counts,"files":files,"cancelled":token.is_cancelled()}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::request::NoEvents;

    #[test]
    fn reflink_errno_classification_separates_fallback_from_real_io_errors() {
        #[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
        {
            assert!(super::super::is_reflink_fallback_errno(libc::EXDEV));
            assert!(super::super::is_reflink_fallback_errno(libc::ENOTSUP));
            assert!(super::super::is_reflink_fallback_errno(libc::EOPNOTSUPP));
            assert!(super::super::is_reflink_fallback_errno(libc::EINVAL));
            assert!(super::super::is_reflink_fallback_errno(libc::ENOSYS));

            assert!(!super::super::is_reflink_fallback_errno(libc::ENOSPC));
            assert!(!super::super::is_reflink_fallback_errno(libc::EIO));
            assert!(!super::super::is_reflink_fallback_errno(libc::EACCES));
            assert!(!super::super::is_reflink_fallback_errno(libc::ENOENT));
            assert!(!super::super::is_reflink_fallback_errno(libc::EEXIST));
            assert!(!super::super::is_reflink_fallback_errno(libc::EROFS));
        }
    }

    #[test]
    fn try_reflink_preserves_cow_isolation_and_propagates_real_errors() {
        let dir = output::WorkDir::new().unwrap();
        let src = dir.path().join("source.bin");
        let dst = dir.path().join("cloned.bin");
        let payload = vec![0x42u8; 64 * 1024];
        std::fs::write(&src, &payload).unwrap();

        let cloned = super::super::try_reflink(&src, &dst).unwrap();
        if cloned {
            assert_eq!(std::fs::read(&dst).unwrap(), payload);
            // Existing destination must fail with a real error (never overwrite).
            assert!(super::super::try_reflink(&src, &dst).is_err());
            // CoW write isolation: mutating source does not affect clone and vice versa.
            std::fs::write(&src, b"mutated-source").unwrap();
            assert_eq!(std::fs::read(&dst).unwrap(), payload);
            std::fs::write(&dst, b"mutated-clone").unwrap();
            assert_eq!(std::fs::read(&src).unwrap(), b"mutated-source");
        }

        if cfg!(any(
            target_os = "macos",
            target_os = "ios",
            target_os = "linux"
        )) {
            let missing = dir.path().join("does-not-exist.bin");
            assert!(super::super::try_reflink(&missing, &dir.path().join("out.bin")).is_err());
        } else {
            assert!(!cloned);
            assert!(!dst.exists());
        }
    }

    #[test]
    fn stage_resource_handles_reflink_fallback_source_change_and_cancellation() {
        let dir = output::WorkDir::new().unwrap();
        let src = dir.path().join("photo.jpg");
        let data = b"verified-export-bytes".to_vec();
        std::fs::write(&src, &data).unwrap();
        let token = StopToken::new();
        let res = snapshot(&src, &token).unwrap();

        // Fallback path (`Ok(false)`) streams, hashes, and writes identical bytes.
        let dst_fallback = dir.path().join("fallback.jpg");
        stage_resource_with_reflink(&res, &dst_fallback, &token, |_, _| Ok(false)).unwrap();
        assert_eq!(std::fs::read(&dst_fallback).unwrap(), data);

        // Real I/O error from reflink propagates instead of falling back.
        let dst_io_err = dir.path().join("io_err.jpg");
        let err = stage_resource_with_reflink(&res, &dst_io_err, &token, |_, _| {
            Err(std::io::Error::from_raw_os_error(libc::ENOSPC))
        })
        .unwrap_err();
        assert!(err.0.contains("io_err.jpg"));

        // Source mutation during clone is detected and rejected.
        let dst_changed = dir.path().join("changed.jpg");
        let mut mutated_src = data.clone();
        mutated_src.push(0x99);
        let err_changed = stage_resource_with_reflink(&res, &dst_changed, &token, |from, to| {
            std::fs::copy(from, to)?;
            std::fs::write(from, &mutated_src)?;
            Ok(true)
        })
        .unwrap_err();
        assert!(err_changed.0.contains("复制期间来源变化"));

        // Cancelled token refuses to stage.
        let cancelled = StopToken::new();
        cancelled.cancel();
        let err_cancel = stage_resource_with_reflink(
            &res,
            &dir.path().join("cancelled.jpg"),
            &cancelled,
            |_, _| Ok(true),
        )
        .unwrap_err();
        assert!(err_cancel.0.contains("已停止"));
    }

    #[test]
    fn export_run_preserves_overwrite_skip_resume_and_cancel_semantics() {
        struct DummyNative;
        impl Native for DummyNative {
            fn image_decodes(&self, _data: &[u8]) -> Option<bool> {
                Some(true)
            }
        }
        let dir = output::WorkDir::new().unwrap();
        let src_dir = dir.path().join("src");
        let out_dir = dir.path().join("out");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&out_dir).unwrap();
        let photo = src_dir.join("sample.jpg");
        let bytes = crate::bench::google_motion_photo(0, 0);
        std::fs::write(&photo, &bytes).unwrap();
        let row = super::super::scanrow::scan_file(&DummyNative, &photo, "sample.jpg", None);

        let token = StopToken::new();
        let planned = plan(
            &DummyNative,
            &token,
            &json!({
                "kind": "originals",
                "direction": "to-apple",
                "folder_export": false,
                "export_data_files": true,
                "items": [{
                    "source": paths::json(&photo),
                    "source_kind": "local",
                    "scan_row": {
                        "source": paths::json(&photo),
                        "relative": row.relative,
                        "motion": row.is_motion,
                        "hdr": row.hdr,
                        "cover": row.cover,
                        "detail": row.detail,
                        "manufacturer": row.manufacturer,
                        "manufacturer_detail": row.manufacturer_detail,
                        "static": row.confirmed_static,
                        "version": row.version.map(version),
                    }
                }]
            }),
        )
        .unwrap();
        assert_eq!(planned["plans"].as_array().unwrap().len(), 1);

        // Initial export -> copied.
        let first = run(
            &NoEvents,
            &token,
            &json!({
                "kind": "originals",
                "output": paths::json(&out_dir),
                "existing_output": "cancel",
                "plans": planned["plans"],
            }),
        )
        .unwrap();
        assert_eq!(first["counts"]["copied"], 1);
        let target_folder =
            PathBuf::from(first["report_data"]["files"][0]["output"].as_str().unwrap());
        assert_eq!(
            std::fs::read(target_folder.join("sample.jpg")).unwrap(),
            bytes
        );

        // Existing output with Skip -> skipped.
        let skipped = run(
            &NoEvents,
            &token,
            &json!({
                "kind": "originals",
                "output": paths::json(&out_dir),
                "existing_output": "skip",
                "plans": planned["plans"],
            }),
        )
        .unwrap();
        assert_eq!(skipped["counts"]["skipped"], 1);

        // Existing output with Resume -> resumed (verified).
        let resumed = run(
            &NoEvents,
            &token,
            &json!({
                "kind": "originals",
                "output": paths::json(&out_dir),
                "existing_output": "resume",
                "plans": planned["plans"],
            }),
        )
        .unwrap();
        assert_eq!(resumed["counts"]["resumed"], 1);

        // Existing output with Overwrite -> copied cleanly.
        let overwritten = run(
            &NoEvents,
            &token,
            &json!({
                "kind": "originals",
                "output": paths::json(&out_dir),
                "existing_output": "overwrite",
                "plans": planned["plans"],
            }),
        )
        .unwrap();
        assert_eq!(overwritten["counts"]["copied"], 1);
        assert_eq!(
            std::fs::read(target_folder.join("sample.jpg")).unwrap(),
            bytes
        );

        // Existing output with Cancel -> cancels token and reports cancelled.
        let cancel_tok = StopToken::new();
        let cancelled = run(
            &NoEvents,
            &cancel_tok,
            &json!({
                "kind": "originals",
                "output": paths::json(&out_dir),
                "existing_output": "cancel",
                "plans": planned["plans"],
            }),
        )
        .unwrap();
        assert_eq!(cancelled["cancelled"], true);
        assert!(cancel_tok.is_cancelled());
    }
}
