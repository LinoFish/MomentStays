//! Source entries (step 2): add folders or individual photo/video files
//! via FileChooser portal or drag-and-drop, remove, clear, and directory monitoring.

use super::Shared;
use crate::engine;
use crate::i18n::{fill, gettext};
use crate::model::sources::{AddError, AddOutcome};
use adw::prelude::*;
use gtk::{gio, glib};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Open the folder chooser (supports selecting one or more folders).
pub fn choose_folder(app: &Shared) {
    if app.busy() || !app.target_confirmed.get() {
        return;
    }
    let dialog = gtk::FileDialog::builder()
        .title(gettext("Add Source Folder"))
        .accept_label(gettext("_Add"))
        .modal(true)
        .build();
    let a = app.clone();
    dialog.select_multiple_folders(Some(&app.w.window), gio::Cancellable::NONE, move |result| {
        let Ok(files) = result else { return };
        let mut paths = Vec::new();
        for i in 0..files.n_items() {
            if let Some(file) = files.item(i).and_downcast::<gio::File>() {
                if let Some(p) = file.path() {
                    paths.push(p);
                }
            }
        }
        if paths.is_empty() {
            a.toast(&gettext("This folder cannot be opened as a local folder."));
            return;
        }
        add_paths(&a, paths);
    });
}

/// Open the photo/video file chooser (supports JPEG, HEIC/HEIF, MOV/MP4).
pub fn choose_files(app: &Shared) {
    if app.busy() || !app.target_confirmed.get() {
        return;
    }
    let media_filter = gtk::FileFilter::new();
    media_filter.set_name(Some(&gettext("Photos and Live Photo Videos")));
    for pat in [
        "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.heic", "*.HEIC", "*.heif", "*.HEIF", "*.mov",
        "*.MOV", "*.mp4", "*.MP4",
    ] {
        media_filter.add_pattern(pat);
    }
    let all_filter = gtk::FileFilter::new();
    all_filter.set_name(Some(&gettext("All Files")));
    all_filter.add_pattern("*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&media_filter);
    filters.append(&all_filter);

    let dialog = gtk::FileDialog::builder()
        .title(gettext("Add Photo Files"))
        .accept_label(gettext("_Add"))
        .filters(&filters)
        .default_filter(&media_filter)
        .modal(true)
        .build();
    let a = app.clone();
    dialog.open_multiple(Some(&app.w.window), gio::Cancellable::NONE, move |result| {
        let Ok(files) = result else { return };
        let mut paths = Vec::new();
        for i in 0..files.n_items() {
            if let Some(file) = files.item(i).and_downcast::<gio::File>() {
                if let Some(p) = file.path() {
                    paths.push(p);
                }
            }
        }
        if paths.is_empty() {
            a.toast(&gettext("These files cannot be opened as local paths."));
            return;
        }
        add_paths(&a, paths);
    });
}

pub fn add_paths(app: &Shared, paths: Vec<PathBuf>) {
    if app.busy() || !app.target_confirmed.get() || paths.is_empty() {
        return;
    }
    let mut added_any = false;
    let mut merged_any = false;
    let mut last_covered = None;
    for path in paths {
        if !path.exists() {
            continue;
        }
        // Validate against any currently selected output folder before adding.
        if let Some(out) = app.output.borrow().clone() {
            let mut candidate = app.sources.borrow().paths();
            candidate.push(path.clone());
            if let Err(err) = engine::validate_output(&candidate, &out) {
                app.toast(&err);
                continue;
            }
        }
        match app.sources.borrow_mut().add(path) {
            Ok(AddOutcome::Added) => added_any = true,
            Ok(AddOutcome::Merged(_)) => {
                added_any = true;
                merged_any = true;
            }
            Err(AddError::AlreadyCovered(existing)) => {
                last_covered = Some(existing);
            }
        }
    }
    if merged_any {
        app.toast(&gettext(
            "Items inside the added folder were merged into it.",
        ));
    } else if !added_any {
        if let Some(existing) = last_covered {
            app.toast(&fill(
                &gettext("Already included in “{folder}”."),
                &[("folder", &display_name(&existing))],
            ));
        }
        return;
    }
    sync_monitors(app);
    super::queue::scan(app, true);
}

pub fn remove_path(app: &Shared, path: &Path) {
    if app.busy() {
        return;
    }
    app.sources.borrow_mut().remove(path);
    if app.queue.borrow().source() == Some(path) {
        app.queue.borrow_mut().set_source(None);
    }
    sync_monitors(app);
    super::queue::scan(app, true);
}

/// Clear Sources and List: forget every source; source files stay untouched.
pub fn clear(app: &Shared) {
    if app.busy() {
        return;
    }
    let paths = app.sources.borrow().paths();
    for p in paths {
        app.sources.borrow_mut().remove(&p);
    }
    app.cache.clear();
    app.cover_caps.borrow_mut().clear();
    app.expanded_burst_groups.borrow_mut().clear();
    app.queue.borrow_mut().set_source(None);
    *app.last.borrow_mut() = None;
    *app.error.borrow_mut() = None;
    app.unconverted
        .set(crate::model::settings::Unconverted::None);
    *app.unconverted_output.borrow_mut() = None;
    sync_monitors(app);
    super::queue::scan(app, false);
}

pub fn set_monitoring(app: &Shared, path: &Path, on: bool) {
    if app.sources.borrow_mut().set_monitoring(path, on) {
        sync_monitors(app);
    }
}

pub fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// Keep one GIO directory monitor per watched folder (directories only).
fn sync_monitors(app: &Shared) {
    let wanted: Vec<PathBuf> = app
        .sources
        .borrow()
        .entries()
        .iter()
        .filter(|e| e.is_dir && e.monitoring)
        .map(|e| e.path.clone())
        .collect();
    let mut monitors = app.monitors.borrow_mut();
    monitors.retain(|path, monitor| {
        let keep = wanted.contains(path);
        if !keep {
            monitor.cancel();
        }
        keep
    });
    for path in wanted {
        if monitors.contains_key(&path) {
            continue;
        }
        let file = gio::File::for_path(&path);
        match file.monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
            Ok(monitor) => {
                let a = app.clone();
                monitor.connect_changed(move |_, _, _, event| {
                    use gio::FileMonitorEvent as E;
                    if matches!(
                        event,
                        E::Created
                            | E::Deleted
                            | E::MovedIn
                            | E::MovedOut
                            | E::Renamed
                            | E::ChangesDoneHint
                    ) {
                        schedule_rescan(&a);
                    }
                });
                monitors.insert(path, monitor);
            }
            Err(e) => app.toast(&fill(
                &gettext("Cannot watch “{folder}”: {error}"),
                &[("folder", &display_name(&path)), ("error", e.message())],
            )),
        }
    }
}

fn schedule_rescan(app: &Shared) {
    if let Some(id) = app.rescan_timer.borrow_mut().take() {
        id.remove();
    }
    let a = app.clone();
    let id = glib::timeout_add_local_once(Duration::from_millis(1500), move || {
        a.rescan_timer.borrow_mut().take();
        if !a.busy() {
            super::queue::scan(&a, true);
        }
    });
    *app.rescan_timer.borrow_mut() = Some(id);
}
