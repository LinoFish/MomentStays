//! Source entries: local files and folders (no Apple Photos library on Linux).

use momentstays_core::engine::paths::normalized;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceEntry {
    pub path: PathBuf,
    pub is_dir: bool,
    /// Rescan automatically when files in the folder change (directories only).
    pub monitoring: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AddOutcome {
    Added,
    /// The folder replaced this many entries it contains.
    Merged(usize),
}

#[derive(Debug, PartialEq, Eq)]
pub enum AddError {
    /// Already listed, or inside a listed folder (scans are recursive).
    AlreadyCovered(PathBuf),
}

#[derive(Default, Debug)]
pub struct Sources {
    entries: Vec<SourceEntry>,
}

fn inside(path: &Path, folder: &Path) -> bool {
    path.starts_with(folder)
}

impl Sources {
    pub fn entries(&self) -> &[SourceEntry] {
        &self.entries
    }
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn paths(&self) -> Vec<PathBuf> {
        self.entries.iter().map(|e| e.path.clone()).collect()
    }

    pub fn add(&mut self, path: PathBuf) -> Result<AddOutcome, AddError> {
        let is_dir = path.is_dir();
        self.add_with_kind(path, is_dir)
    }

    pub fn add_with_kind(&mut self, path: PathBuf, is_dir: bool) -> Result<AddOutcome, AddError> {
        let path = normalized(&path);
        if let Some(cover) = self
            .entries
            .iter()
            .find(|e| (e.is_dir && inside(&path, &e.path)) || (!e.is_dir && e.path == path))
        {
            return Err(AddError::AlreadyCovered(cover.path.clone()));
        }
        let merged = if is_dir {
            let before = self.entries.len();
            self.entries.retain(|e| !inside(&e.path, &path));
            before - self.entries.len()
        } else {
            0
        };
        self.entries.push(SourceEntry {
            path,
            is_dir,
            monitoring: false,
        });
        Ok(if merged > 0 {
            AddOutcome::Merged(merged)
        } else {
            AddOutcome::Added
        })
    }

    pub fn remove(&mut self, path: &Path) -> Option<SourceEntry> {
        let path = normalized(path);
        let i = self.entries.iter().position(|e| e.path == path)?;
        Some(self.entries.remove(i))
    }

    pub fn set_monitoring(&mut self, path: &Path, on: bool) -> bool {
        let path = normalized(path);
        match self.entries.iter_mut().find(|e| e.path == path && e.is_dir) {
            Some(e) if e.monitoring != on => {
                e.monitoring = on;
                true
            }
            _ => false,
        }
    }

    /// Fast pre-check; runtime validation also calls `engine::validate_output`.
    #[cfg(test)]
    pub fn conflicts_with_output(&self, output: &Path) -> bool {
        let out = normalized(output);
        self.entries.iter().any(|e| {
            if e.is_dir {
                inside(&out, &e.path)
            } else {
                e.path.parent().is_some_and(|p| p == out) || e.path == out
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_remove_merge_files_and_folders() {
        let mut s = Sources::default();
        assert_eq!(
            s.add_with_kind("/photos/a".into(), true),
            Ok(AddOutcome::Added)
        );
        assert_eq!(
            s.add_with_kind("/photos/b.jpg".into(), false),
            Ok(AddOutcome::Added)
        );
        // Exact duplicate file and file inside listed folder are rejected.
        assert_eq!(
            s.add_with_kind("/photos/b.jpg".into(), false),
            Err(AddError::AlreadyCovered("/photos/b.jpg".into()))
        );
        assert_eq!(
            s.add_with_kind("/photos/a/sub.jpg".into(), false),
            Err(AddError::AlreadyCovered("/photos/a".into()))
        );
        assert_eq!(
            s.add_with_kind("/photos/a/sub".into(), true),
            Err(AddError::AlreadyCovered("/photos/a".into()))
        );
        // Sibling sharing a string prefix is not nested.
        assert_eq!(
            s.add_with_kind("/photos/ab".into(), true),
            Ok(AddOutcome::Added)
        );
        // Parent folder merges all children (folder + file).
        assert_eq!(
            s.add_with_kind("/photos".into(), true),
            Ok(AddOutcome::Merged(3))
        );
        assert_eq!(s.paths(), vec![PathBuf::from("/photos")]);
        assert!(s.remove(Path::new("/photos")).is_some());
        assert!(s.is_empty());
        assert!(s.remove(Path::new("/photos")).is_none());
    }

    #[test]
    fn monitoring_only_for_directories() {
        let mut s = Sources::default();
        s.add_with_kind("/a".into(), true).ok();
        s.add_with_kind("/f.jpg".into(), false).ok();
        assert!(!s.entries()[0].monitoring);
        assert!(s.set_monitoring(Path::new("/a"), true));
        assert!(!s.set_monitoring(Path::new("/a"), true));
        assert!(!s.set_monitoring(Path::new("/f.jpg"), true));
        assert!(s.entries()[0].monitoring);
        assert!(!s.entries()[1].monitoring);
        assert!(!s.set_monitoring(Path::new("/missing"), true));
    }

    #[test]
    fn output_conflict_checks_folders_and_file_parents() {
        let mut s = Sources::default();
        s.add_with_kind("/photos".into(), true).ok();
        s.add_with_kind("/single/a.jpg".into(), false).ok();
        assert!(s.conflicts_with_output(Path::new("/photos")));
        assert!(s.conflicts_with_output(Path::new("/photos/out")));
        assert!(!s.conflicts_with_output(Path::new("/photos-out")));
        assert!(s.conflicts_with_output(Path::new("/single")));
        assert!(!s.conflicts_with_output(Path::new("/single/out")));
        assert!(!s.conflicts_with_output(Path::new("/export")));
    }
}
