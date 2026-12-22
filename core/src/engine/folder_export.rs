//! Flat output names and publication shared by conversion and verified copies.
use super::{
    batch::ExistingOutput, failure, hash_file, identity::SourceVersion, io_error, output, paths,
    StopToken,
};
use crate::{Error, Result};
use serde_json::{json, Map, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub(crate) fn namespace(kind: &str, identity: &str) -> String {
    crate::sha256_hex(format!("{kind}\0{identity}").as_bytes())[..16].to_owned()
}

pub(crate) fn name(namespace: &str, filename: &str) -> String {
    format!("{namespace}-{filename}")
}

pub(crate) fn renamed(namespace: &str, old_namespace: Option<&str>, filename: &str) -> String {
    let original = old_namespace
        .and_then(|old| filename.strip_prefix(old))
        .and_then(|suffix| suffix.strip_prefix('-'))
        .unwrap_or(filename);
    name(namespace, original)
}

pub(crate) fn archive(role: &str) -> bool {
    role.starts_with("legacy_") || role.starts_with("burst_original_")
}

/// Project a fully verified package manifest onto the resources actually published.
pub(crate) fn project(manifest: &Value, namespace: Option<&str>, data: bool) -> Value {
    let mut projected = manifest.clone();
    let old_namespace = manifest["flat_namespace"].as_str();
    if let Some(namespace) = namespace {
        projected.as_object_mut().unwrap().remove("data_file");
        projected["flat_namespace"] = json!(namespace);
    }
    let mut names = Map::new();
    let mut hashes = Map::new();
    if let Some(files) = manifest["output_files"].as_object() {
        for (role, value) in files {
            let Some(original) = value.as_str() else {
                continue;
            };
            if !data && archive(role) {
                projected["archives_omitted"] = json!(true);
                projected.as_object_mut().unwrap().remove("preservation");
                continue;
            }
            let published = namespace.map_or_else(
                || original.to_owned(),
                |ns| renamed(ns, old_namespace, original),
            );
            hashes.insert(
                published.clone(),
                manifest["output_sha256"][original].clone(),
            );
            names.insert(role.clone(), json!(published));
        }
    }
    let members = projected
        .get_mut("burst")
        .and_then(|burst| burst.get_mut("members"))
        .and_then(Value::as_array_mut);
    if let (Some(namespace), Some(members)) = (namespace, members) {
        for member in members {
            if let Some(original) = member["file"].as_str() {
                member["file"] = json!(renamed(namespace, old_namespace, original));
            }
        }
    }
    projected["output_files"] = json!(names);
    projected["output_sha256"] = json!(hashes);
    projected
}

static PUBLISH: Mutex<()> = Mutex::new(());

fn occupied(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_error(path, e)),
    }
}

fn still_owns(path: &Path, identity: SourceVersion) -> bool {
    SourceVersion::read(path).is_some_and(|v| {
        v.device == identity.device
            && v.inode == identity.inode
            && v.modified_ns == identity.modified_ns
            && v.size == identity.size
    })
}

/// All files are staged beside their destination. Serialize in-process commits
/// and resolve a conflict for the whole set. Hold old files until commit so
/// cancellation or a failed move can restore the previous set.
pub(crate) fn publish(
    files: &[(PathBuf, PathBuf)],
    token: &StopToken,
    decide: impl FnOnce(&Path) -> ExistingOutput,
) -> Result<&'static str> {
    let _lock = PUBLISH.lock().unwrap_or_else(|p| p.into_inner());
    if token.is_cancelled() {
        return failure("已停止；当前暂存结果未发布");
    }
    let present: Vec<bool> = files
        .iter()
        .map(|(_, to)| occupied(to))
        .collect::<Result<_>>()?;
    let conflict = present.iter().position(|exists| *exists);
    if let Some(index) = conflict {
        let policy = decide(&files[index].1);
        if token.is_cancelled() {
            return failure("已停止；当前暂存结果未发布");
        }
        match policy {
            ExistingOutput::Cancel => token.cancel(),
            ExistingOutput::Skip => return Ok("skipped"),
            ExistingOutput::Resume => {
                for (from, to) in files {
                    if SourceVersion::read(to).is_none() || hash_file(from)? != hash_file(to)? {
                        return failure("已有输出不完整或内容不同，请显式选择覆盖");
                    }
                }
                return Ok("resumed");
            }
            ExistingOutput::Overwrite => {}
        }
    }
    if token.is_cancelled() {
        return failure("已停止；当前暂存结果未发布");
    }
    let backup = conflict
        .map(|i| output::Stage::new(&files[i].1))
        .transpose()?;
    let mut moved = Vec::new();
    let mut saved = Vec::new();
    let commit = (|| -> Result<()> {
        for (index, (from, to)) in files.iter().enumerate() {
            if token.is_cancelled() {
                return failure("已停止；当前暂存结果未发布");
            }
            if present[index] {
                let previous = SourceVersion::read(to)
                    .ok_or_else(|| Error::new("同名目标不是普通文件，未覆盖"))?;
                let old = backup.as_ref().unwrap().path().join(index.to_string());
                output::rename_dir(to, &old, false).map_err(|e| io_error(to, e))?;
                let unchanged = still_owns(&old, previous);
                saved.push((old, to));
                if !unchanged {
                    return failure("已有输出不完整或内容不同，请显式选择覆盖");
                }
            }
            let identity =
                SourceVersion::read(from).ok_or_else(|| Error::new("暂存文件不可读取"))?;
            output::rename_dir(from, to, false).map_err(|e| io_error(to, e))?;
            moved.push((to, identity));
        }
        Ok(())
    })();
    if let Err(error) = commit {
        for (to, identity) in moved.into_iter().rev() {
            if still_owns(to, identity) {
                let _ = fs::remove_file(to);
            }
        }
        for (old, to) in saved.into_iter().rev() {
            if output::rename_dir(&old, to, false).is_err() {
                let path = backup.unwrap().preserve();
                return failure(format!(
                    "恢复输出失败，备份保留在 {}：{error}",
                    path.display()
                ));
            }
        }
        return Err(error);
    }
    Ok("copied")
}

pub(crate) fn batch_publish(
    stage: &Path,
    root: &Path,
    namespace: &str,
    data: bool,
    result: &mut Value,
    token: &StopToken,
    decide: impl FnOnce(&Path) -> ExistingOutput,
) -> Result<()> {
    let manifest = output::verify(stage)?;
    let mut projected = project(&manifest, Some(namespace), data);
    if projected["options"].get("export_data_files").is_some() {
        projected["options"]["export_data_files"] = json!(data);
    }
    let mut files = Vec::new();
    for (role, published) in projected["output_files"].as_object().unwrap() {
        let original = manifest["output_files"][role].as_str().unwrap();
        files.push((stage.join(original), root.join(published.as_str().unwrap())));
    }
    if data {
        let sidecar = name(namespace, output::MANIFEST);
        projected["data_file"] = json!(sidecar);
        super::write_json(&projected, &stage.join(output::MANIFEST))?;
        files.push((stage.join(output::MANIFEST), root.join(sidecar)));
    }
    match publish(&files, token, decide)? {
        "skipped" => {
            *result = json!({"status":"skipped","detail":"已有同名输出，按本次选择跳过"});
        }
        status => {
            if status == "resumed" {
                result["status"] = json!("resumed");
            }
            result["output"] = paths::json(root);
            result["output_files"] = projected["output_files"].clone();
            if projected["burst"].is_object() {
                result["burst"] = projected["burst"].clone();
            }
            result["verification"] = projected;
        }
    }
    Ok(())
}
