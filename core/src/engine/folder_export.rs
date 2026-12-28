//! Flat output names and publication shared by conversion and verified copies.
use super::{
    batch::ExistingOutput, failure, hash_file, identity::SourceVersion, io_error, output, paths,
    StopToken,
};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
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

#[derive(Serialize, Deserialize)]
struct PublishEntry {
    name: std::ffi::OsString,
    original: Option<SourceVersion>,
    replacement: SourceVersion,
}

fn discard_committed(dir: &Path) -> Result<()> {
    if !occupied(dir)? {
        return Ok(());
    }
    if !fs::symlink_metadata(dir)
        .map_err(|e| io_error(dir, e))?
        .is_dir()
    {
        return failure("导出目标目录无效");
    }
    let journal = dir.join("publish.json");
    if occupied(&journal)? {
        let entries = read_journal(&journal)?;
        for index in 0..entries.len() {
            let backup = dir.join(index.to_string());
            if occupied(&backup)? {
                fs::remove_file(&backup).map_err(|e| io_error(&backup, e))?;
            }
        }
        fs::remove_file(&journal).map_err(|e| io_error(&journal, e))?;
    }
    fs::remove_dir(dir).map_err(|e| io_error(dir, e))
}

fn read_journal(journal: &Path) -> Result<Vec<PublishEntry>> {
    serde_json::from_slice(&fs::read(journal).map_err(|e| io_error(journal, e))?)
        .map_err(|e| Error::new(format!("无法读取导出恢复记录：{e}")))
}

fn recover(root: &Path, active: &Path) -> Result<()> {
    if !occupied(active)? {
        return Ok(());
    }
    if !fs::symlink_metadata(active)
        .map_err(|e| io_error(active, e))?
        .is_dir()
    {
        return failure("导出目标目录无效");
    }
    let entries = read_journal(&active.join("publish.json"))?;
    for (index, entry) in entries.iter().enumerate().rev() {
        let name = Path::new(&entry.name);
        if !matches!(
            name.components().next(),
            Some(std::path::Component::Normal(_))
        ) || name.components().count() != 1
        {
            return failure("导出恢复记录中的文件名无效");
        }
        let to = root.join(name);
        let old = active.join(index.to_string());
        if !occupied(&old)?
            && entry
                .original
                .is_some_and(|identity| still_owns(&to, identity))
        {
            continue;
        }
        if still_owns(&to, entry.replacement) {
            fs::remove_file(&to).map_err(|e| io_error(&to, e))?;
        } else if occupied(&to)? {
            return failure(format!(
                "导出恢复遇到已变化的目标，备份保留在 {}",
                active.display()
            ));
        }
        if let Some(identity) = entry.original {
            if !still_owns(&old, identity) {
                return failure(format!(
                    "导出恢复缺少原文件，备份保留在 {}",
                    active.display()
                ));
            }
            output::rename_dir(&old, &to, false).map_err(|e| io_error(&to, e))?;
        }
    }
    // Rename the whole transaction before removing its journal and backups.
    let done = active.with_file_name("done");
    fs::rename(active, &done).map_err(|e| io_error(active, e))?;
    discard_committed(&done)
}

type PublicationLocks = HashMap<PathBuf, Weak<Mutex<()>>>;

fn publication_lock(root: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<PublicationLocks>> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if let Some(lock) = locks.get(root).and_then(Weak::upgrade) {
        return lock;
    }
    locks.retain(|_, lock| lock.strong_count() > 0);
    let lock = Arc::new(Mutex::new(()));
    locks.insert(root.to_path_buf(), Arc::downgrade(&lock));
    lock
}

#[derive(Debug, PartialEq, Eq)]
enum Publication {
    Published,
    Resumed,
    Skipped,
}

impl Publication {
    fn export_status(self) -> &'static str {
        match self {
            Self::Published => "copied",
            Self::Resumed => "resumed",
            Self::Skipped => "skipped",
        }
    }
}

/// Recover any interrupted publication before evaluating conflicts, then publish
/// with a journal protected by an OS lock shared by writers to this directory.
pub(crate) fn publish(
    files: &[(PathBuf, PathBuf)],
    token: &StopToken,
    decide: impl FnOnce(&Path) -> ExistingOutput,
) -> Result<&'static str> {
    publish_files(files, None, token, decide).map(Publication::export_status)
}

fn staged_version(
    path: &Path,
    verified: Option<&BTreeMap<String, SourceVersion>>,
) -> Result<SourceVersion> {
    let version = SourceVersion::read(path).ok_or_else(|| Error::new("暂存文件不可读取"))?;
    if let Some(expected) = verified.and_then(|files| {
        path.file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| files.get(name))
    }) {
        if version != *expected {
            return failure("暂存文件在发布前变化");
        }
    }
    Ok(version)
}

fn publish_files(
    files: &[(PathBuf, PathBuf)],
    verified: Option<&BTreeMap<String, SourceVersion>>,
    token: &StopToken,
    decide: impl FnOnce(&Path) -> ExistingOutput,
) -> Result<Publication> {
    let Some((_, first)) = files.first() else {
        return Ok(Publication::Published);
    };
    let root = first
        .parent()
        .ok_or_else(|| Error::new("导出目标目录无效"))?;
    // Let this process's workers wake as soon as publication finishes. The file
    // lock still coordinates separate processes and recovery after interruption.
    let local_lock = publication_lock(root);
    let _local_guard = local_lock.lock().unwrap_or_else(|p| p.into_inner());
    if token.is_cancelled() {
        return failure("已停止；当前暂存结果未发布");
    }
    let control = root.join(".momentstays-publish");
    if let [(from, to)] = files {
        if !occupied(&control)? && !occupied(to)? {
            staged_version(from, verified)?;
            // One new file has no old data to restore or group to roll back.
            // A no-replace move publishes the whole file or leaves it staged.
            if token.is_cancelled() {
                return failure("已停止；当前暂存结果未发布");
            }
            match output::rename_dir(from, to, false) {
                Ok(()) => return Ok(Publication::Published),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(io_error(to, error)),
            }
        }
    }
    fs::create_dir_all(&control).map_err(|e| io_error(&control, e))?;
    if !fs::symlink_metadata(&control)
        .map_err(|e| io_error(&control, e))?
        .is_dir()
    {
        return failure("导出目标目录无效");
    }
    let lock_path = control.join("lock");
    let active = control.join("active");
    let done = control.join("done");
    // Declared before `lock` so `lock` drops first (required on Windows) and
    // cleanup runs while `_local_guard` still serializes this process.
    struct ControlCleanup<'a> {
        control: &'a Path,
        lock_path: &'a Path,
        active: &'a Path,
        done: &'a Path,
    }
    impl Drop for ControlCleanup<'_> {
        fn drop(&mut self) {
            if !occupied(self.active).unwrap_or(true) && !occupied(self.done).unwrap_or(true) {
                let _ = fs::remove_file(self.lock_path);
                let _ = fs::remove_dir(self.control);
            }
        }
    }
    let _cleanup = ControlCleanup {
        control: &control,
        lock_path: &lock_path,
        active: &active,
        done: &done,
    };
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|e| io_error(&lock_path, e))?;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if !token.is_cancelled() => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(std::fs::TryLockError::WouldBlock) => return failure("已停止；当前暂存结果未发布"),
            Err(std::fs::TryLockError::Error(error)) => return Err(io_error(&lock_path, error)),
        }
    }
    discard_committed(&done)?;
    recover(root, &active)?;
    if token.is_cancelled() {
        return failure("已停止；当前暂存结果未发布");
    }

    if let [(from, to)] = files {
        if !occupied(to)? {
            staged_version(from, verified)?;
            if token.is_cancelled() {
                return failure("已停止；当前暂存结果未发布");
            }
            match output::rename_dir(from, to, false) {
                Ok(()) => return Ok(Publication::Published),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(io_error(to, error)),
            }
        }
    }

    let present: Vec<bool> = files
        .iter()
        .map(|(_, to)| occupied(to))
        .collect::<Result<_>>()?;
    if let Some(index) = present.iter().position(|present| *present) {
        let policy = decide(&files[index].1);
        if token.is_cancelled() {
            return failure("已停止；当前暂存结果未发布");
        }
        match policy {
            ExistingOutput::Cancel => token.cancel(),
            ExistingOutput::Skip => return Ok(Publication::Skipped),
            ExistingOutput::Resume => {
                for (from, to) in files {
                    staged_version(from, verified)?;
                    if SourceVersion::read(to).is_none() || hash_file(from)? != hash_file(to)? {
                        return failure("已有输出不完整或内容不同，请显式选择覆盖");
                    }
                }
                return Ok(Publication::Resumed);
            }
            ExistingOutput::Overwrite => {}
        }
    }
    if token.is_cancelled() {
        return failure("已停止；当前暂存结果未发布");
    }
    let mut names = std::collections::HashSet::new();
    let mut entries = Vec::with_capacity(files.len());
    for ((from, to), present) in files.iter().zip(present) {
        if to.parent() != Some(root) {
            return failure("同组导出文件必须位于同一目录");
        }
        let name = to.file_name().ok_or_else(|| Error::new("导出文件名无效"))?;
        if !names.insert(name) {
            return failure("同组导出文件名重复");
        }
        let original = if present {
            Some(
                SourceVersion::read(to)
                    .ok_or_else(|| Error::new("同名目标不是普通文件，未覆盖"))?,
            )
        } else {
            None
        };
        entries.push(PublishEntry {
            name: name.to_owned(),
            original,
            replacement: staged_version(from, verified)?,
        });
    }
    let pending = output::Stage::new(&active)?;
    let journal = pending.path().join("publish.json");
    let data = serde_json::to_vec(&entries).map_err(|e| Error::new(e.to_string()))?;
    fs::File::create(&journal)
        .and_then(|mut file| {
            file.write_all(&data)?;
            file.sync_all()
        })
        .map_err(|e| io_error(&journal, e))?;
    fs::rename(pending.path(), &active).map_err(|e| io_error(&active, e))?;

    let commit = (|| -> Result<()> {
        for (index, ((from, to), entry)) in files.iter().zip(&entries).enumerate() {
            if token.is_cancelled() {
                return failure("已停止；当前暂存结果未发布");
            }
            if let Some(original) = entry.original {
                if !still_owns(to, original) {
                    return failure("已有输出在发布前变化，未覆盖");
                }
                let old = active.join(index.to_string());
                output::rename_dir(to, &old, false).map_err(|e| io_error(to, e))?;
                if !still_owns(&old, original) {
                    output::rename_dir(&old, to, false).map_err(|e| io_error(to, e))?;
                    return failure("已有输出在发布前变化，未覆盖");
                }
            }
            if SourceVersion::read(from) != Some(entry.replacement) {
                return failure("暂存文件在发布前变化");
            }
            output::rename_dir(from, to, false).map_err(|e| io_error(to, e))?;
        }
        fs::rename(&active, &done).map_err(|e| io_error(&active, e))
    })();
    if let Err(error) = commit {
        recover(root, &active)?;
        return Err(error);
    }
    // Committed outputs are valid even if deletion of the backup must wait.
    let _ = discard_committed(&done);
    Ok(Publication::Published)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn batch_publish(
    stage: &Path,
    root: &Path,
    namespace: &str,
    data: bool,
    result: &mut Value,
    verified: &output::VerifiedPackage,
    token: &StopToken,
    decide: impl FnOnce(&Path) -> ExistingOutput,
) -> Result<output::ItemStatus> {
    let read_manifest;
    let (manifest, versions) = match verified.files_in(stage) {
        Some(versions) => (&verified.manifest, Some(versions)),
        None => {
            read_manifest = output::verify(stage)?;
            (&read_manifest, None)
        }
    };
    let mut projected = project(manifest, Some(namespace), data);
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
    let publication = publish_files(&files, versions, token, decide)?;
    match publication {
        Publication::Skipped => {
            *result = json!({"detail":"已有同名输出，按本次选择跳过"});
            Ok(output::ItemStatus::Skipped)
        }
        Publication::Published | Publication::Resumed => {
            result["output"] = paths::json(root);
            result["output_files"] = projected["output_files"].clone();
            if projected["burst"].is_object() {
                result["burst"] = projected["burst"].clone();
            }
            result["verification"] = projected;
            Ok(if publication == Publication::Published {
                output::ItemStatus::Converted
            } else {
                output::ItemStatus::Resumed
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_verified_media_changed_while_deciding_conflict() {
        let temp = output::WorkDir::new().unwrap();
        let root = temp.path();
        let staged = root.join("converted.jpg");
        let destination = root.join("published.jpg");
        fs::write(&staged, b"verified").unwrap();
        fs::write(&destination, b"existing").unwrap();
        let versions = BTreeMap::from([(
            "converted.jpg".to_owned(),
            SourceVersion::read(&staged).unwrap(),
        )]);
        let error = publish_files(
            &[(staged.clone(), destination.clone())],
            Some(&versions),
            &StopToken::new(),
            |_| {
                fs::write(&staged, b"changed bytes").unwrap();
                ExistingOutput::Overwrite
            },
        )
        .unwrap_err();
        assert!(error.0.contains("暂存文件在发布前变化"));
        assert_eq!(fs::read(destination).unwrap(), b"existing");
    }

    #[test]
    fn publishes_one_new_file_without_leaving_a_transaction_and_preserves_conflicts() {
        let temp = output::WorkDir::new().unwrap();
        let root = temp.path();
        let staged = root.join("staged.jpg");
        let destination = root.join("published.jpg");
        let files = [(staged.clone(), destination.clone())];
        let token = StopToken::new();
        fs::write(&staged, b"first").unwrap();
        assert_eq!(
            publish(&files, &token, |_| panic!(
                "new destination cannot conflict"
            ))
            .unwrap(),
            "copied"
        );
        assert!(!staged.exists());
        assert_eq!(fs::read(&destination).unwrap(), b"first");
        assert!(!root.join(".momentstays-publish").exists());
        fs::write(&staged, b"second").unwrap();
        assert_eq!(
            publish(&files, &token, |_| ExistingOutput::Skip).unwrap(),
            "skipped"
        );
        assert_eq!(fs::read(&destination).unwrap(), b"first");
        assert!(!root.join(".momentstays-publish").exists());
        assert_eq!(
            publish(&files, &token, |_| ExistingOutput::Overwrite).unwrap(),
            "copied"
        );
        assert_eq!(fs::read(&destination).unwrap(), b"second");
        assert!(!root.join(".momentstays-publish").exists());
    }

    #[test]
    fn restores_interrupted_group_before_asking_about_existing_outputs() {
        let temp = output::WorkDir::new().unwrap();
        let root = temp.path();
        let active = root.join(".momentstays-publish/active");
        fs::create_dir_all(&active).unwrap();
        let staged = root.join("staged");
        fs::create_dir(&staged).unwrap();
        let files = ["still.jpg", "clip.mov"].map(|name| (staged.join(name), root.join(name)));
        let entries: Vec<_> = files
            .iter()
            .map(|(from, to)| {
                fs::write(from, b"new").unwrap();
                fs::write(to, b"old").unwrap();
                PublishEntry {
                    name: to.file_name().unwrap().to_owned(),
                    original: SourceVersion::read(to),
                    replacement: SourceVersion::read(from).unwrap(),
                }
            })
            .collect();
        fs::write(
            active.join("publish.json"),
            serde_json::to_vec(&entries).unwrap(),
        )
        .unwrap();
        fs::rename(&files[0].1, active.join("0")).unwrap();
        fs::rename(&files[0].0, &files[0].1).unwrap();
        fs::rename(&files[1].1, active.join("1")).unwrap();

        let outcome = publish(&files, &StopToken::new(), |_| {
            assert_eq!(fs::read(&files[0].1).unwrap(), b"old");
            assert_eq!(fs::read(&files[1].1).unwrap(), b"old");
            ExistingOutput::Skip
        })
        .unwrap();
        assert_eq!(outcome, "skipped");
        assert!(!active.exists());
    }

    #[test]
    fn restores_interrupted_group_when_backup_exists_even_if_versions_collide() {
        let temp = output::WorkDir::new().unwrap();
        let root = temp.path();
        let active = root.join(".momentstays-publish/active");
        fs::create_dir_all(&active).unwrap();
        let staged = root.join("staged");
        fs::create_dir(&staged).unwrap();
        let from = staged.join("still.jpg");
        let to = root.join("still.jpg");
        fs::write(&from, b"new").unwrap();
        fs::write(&to, b"old").unwrap();
        let entries = vec![PublishEntry {
            name: to.file_name().unwrap().to_owned(),
            original: SourceVersion::read(&to),
            replacement: SourceVersion::read(&from).unwrap(),
        }];
        fs::write(
            active.join("publish.json"),
            serde_json::to_vec(&entries).unwrap(),
        )
        .unwrap();
        fs::rename(&to, active.join("0")).unwrap();
        fs::rename(&from, &to).unwrap();
        let outcome = publish(&[(from, to.clone())], &StopToken::new(), |_| {
            assert_eq!(fs::read(&to).unwrap(), b"old");
            ExistingOutput::Skip
        })
        .unwrap();
        assert_eq!(outcome, "skipped");
        assert!(!active.exists());
    }
}
