//! Output locations, running the approved plan off the main thread
//! (conversion, then the unchanged export), progress and results.

use super::{sources::display_name, LastRun, Shared};
use crate::engine::{self, SharedProgress};
use crate::i18n::{fill, gettext};
use crate::model::plan::launch_validate;
use crate::model::queue::PhotoState;
use crate::model::settings::{
    batch_request, originals_export_request, originals_plan_request, ExportMode, Unconverted,
    VideoTrack,
};
use crate::model::summary::ConversionReport;
use adw::prelude::*;
use gtk::{gio, glib};
use momentstays_core::engine::scanrow::SourceVersion;
use momentstays_core::engine::StopToken;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

fn pick_folder(
    app: &Shared,
    title: &str,
    initial: Option<PathBuf>,
    done: impl Fn(&Shared, PathBuf) + 'static,
) {
    if app.busy() {
        return;
    }
    let dialog = gtk::FileDialog::builder()
        .title(title)
        .accept_label(gettext("_Select"))
        .modal(true)
        .build();
    if let Some(current) = initial {
        dialog.set_initial_folder(Some(&gio::File::for_path(current)));
    }
    let a = app.clone();
    dialog.select_folder(Some(&app.w.window), gio::Cancellable::NONE, move |result| {
        let Ok(file) = result else { return };
        let Some(path) = file.path() else {
            a.toast(&gettext("This folder cannot be opened as a local folder."));
            return;
        };
        let sources = a.sources.borrow().paths();
        if !sources.is_empty() {
            if let Err(err) = engine::validate_output(&sources, &path) {
                a.toast(&err);
                return;
            }
        }
        done(&a, path);
        super::sync(&a);
    });
}

/// Choose this run's output folder (portal); optionally start once chosen.
pub fn choose_output(app: &Shared, then_start: bool) {
    let initial = app.output.borrow().clone();
    pick_folder(
        app,
        &gettext("Choose Output Folder"),
        initial,
        move |a, path| {
            *a.output.borrow_mut() = Some(path);
            if then_start {
                start(a);
            }
        },
    );
}

pub fn choose_unconverted_output(app: &Shared) {
    let initial = app.unconverted_output.borrow().clone();
    pick_folder(
        app,
        &gettext("Choose an unchanged-export folder"),
        initial,
        |a, path| {
            *a.unconverted_output.borrow_mut() = Some(path);
        },
    );
}

pub fn install(app: &Shared) {
    let action = gio::SimpleAction::new("choose-unconverted-output", None);
    let a = app.clone();
    action.connect_activate(move |_, _| choose_unconverted_output(&a));
    app.w.window.add_action(&action);
}

struct Job {
    batch: Option<Value>,
    output_mode: String,
    cover_sources: Vec<String>,
    originals: Option<(Vec<Value>, PathBuf)>,
    ready_rows: Vec<Value>,
    existing: crate::model::settings::ExistingOutput,
    direction: crate::model::settings::Direction,
    export_data_files: bool,
}

struct Outcome {
    batch: Option<Result<Value, String>>,
    originals: Option<Result<Value, String>>,
}

fn run_job(job: Job, progress: Arc<SharedProgress>, token: Arc<StopToken>) -> Outcome {
    let batch = job
        .batch
        .as_ref()
        .map(|req| engine::run(req, progress.clone(), token.clone()));
    let originals = job.originals.map(|(mut rows, root)| {
        if let Some(Ok(reply)) = &batch {
            let failed: HashSet<&str> = reply["report_data"]["files"]
                .as_array()
                .map(|f| {
                    f.iter()
                        .filter(|f| f["status"] == "failed")
                        .filter_map(|f| f["source"].as_str())
                        .collect()
                })
                .unwrap_or_default();
            rows.extend(
                job.ready_rows
                    .iter()
                    .filter(|r| r["source"].as_str().is_some_and(|s| failed.contains(s)))
                    .cloned(),
            );
        }
        if rows.is_empty() || token.is_cancelled() {
            return Ok(json!({"counts": {}, "report_data": {"files": []}}));
        }
        let plan = engine::run(
            &originals_plan_request(job.direction, &rows, job.export_data_files),
            Arc::default(),
            token.clone(),
        )?;
        let mut reply = engine::run(
            &originals_export_request(&plan["plans"], &root, job.existing),
            progress.clone(),
            token.clone(),
        )?;
        if let (Some(files), Some(failed)) = (
            reply["report_data"]["files"].as_array_mut(),
            plan["files"].as_array(),
        ) {
            files.extend(failed.iter().cloned());
            if let Some(n) = reply["counts"]["failed"].as_u64() {
                reply["counts"]["failed"] = Value::from(n + failed.len() as u64);
            }
        }
        Ok(reply)
    });
    Outcome { batch, originals }
}

/// Approve the plan and run it (macOS `approveMigrationReview` + `launchConversion`).
pub fn start(app: &Shared) {
    if app.busy() || app.scanning.get() {
        return;
    }
    let facts = app.facts();
    if !facts.can_approve() {
        return;
    }
    let Some(output) = app.output.borrow().clone() else {
        choose_output(app, true);
        return;
    };
    let source_paths = app.sources.borrow().paths();
    if let Err(err) = engine::validate_output(&source_paths, &output) {
        app.toast(&err);
        return;
    }

    let groups = app.groups.borrow().clone();
    let choices = app.with_plan(|p| p.burst_choices(&groups));
    app.settings.borrow_mut().burst_choices = choices;

    let (ready_items, unconverted_rows, scope_ids) = app.with_plan(|p| {
        let q = app.queue.borrow();
        let ready: Vec<_> = p
            .ready_indices()
            .iter()
            .filter_map(|&i| q.get(i).cloned())
            .filter(|it| p.category(&it.id) != PhotoState::Manual)
            .collect();
        let unconverted: Vec<Value> = p
            .unconverted_indices()
            .iter()
            .filter_map(|&i| q.get(i).map(|it| it.row.clone()))
            .collect();
        let scope: HashSet<String> = p
            .scope_indices()
            .iter()
            .filter_map(|&i| q.get(i).map(|it| it.id.clone()))
            .collect();
        (ready, unconverted, scope)
    });

    // Validate SourceVersion freshness via core `launch-validate`.
    let target_ids: Vec<String> = ready_items.iter().map(|it| it.id.clone()).collect();
    let changed_ids: Vec<String> = ready_items
        .iter()
        .filter(|it| it.version.is_some() && SourceVersion::read(&it.source) != it.version)
        .map(|it| it.id.clone())
        .collect();
    if !ready_items.is_empty() {
        if let Err(msg) = launch_validate(&target_ids, &changed_ids) {
            app.toast(&msg);
            return;
        }
    }

    // Apply per-job overrides (manual midpoints -> missing_time: "midpoint", etc.).
    let mut job_settings = app.settings.borrow().clone();
    if !ready_items.is_empty() {
        let targets: Vec<(bool, bool, bool)> = ready_items
            .iter()
            .map(|it| {
                (
                    it.is_motion,
                    it.burst.is_some(),
                    job_settings.manual_midpoints.get(&it.id) == Some(&true),
                )
            })
            .collect();
        let over = engine::batch_job_settings(&targets);
        if over["export_mode"].as_str() == Some("livephoto") {
            job_settings.export_mode = ExportMode::LivePhoto;
        }
        if over["track"].as_str() == Some("primary") {
            job_settings.track = VideoTrack::Primary;
        }
        if over["clear_covers"] == true {
            job_settings.cover_selections.clear();
            job_settings.manual_covers.clear();
        }
        if let Some(mt) = over["missing_time"].as_str() {
            job_settings.missing_time = mt.to_string();
        }
    }

    let originals_root = match app.unconverted.get() {
        Unconverted::None => None,
        Unconverted::SameLocation => Some(output.clone()),
        Unconverted::SeparateLocation => app.unconverted_output.borrow().clone(),
    };
    let sources: Vec<PathBuf> = ready_items.iter().map(|i| i.source.clone()).collect();
    let rows: Vec<Value> = ready_items.iter().map(|i| i.row.clone()).collect();
    let burst_plans: Vec<Value> = groups.iter().map(|g| g.raw.clone()).collect();
    let cover_sources: Vec<String> = job_settings.cover_selections.keys().cloned().collect();
    let output_mode = job_settings.export_mode.engine().to_string();

    let job = Job {
        batch: (!sources.is_empty())
            .then(|| batch_request(&job_settings, &sources, &rows, &burst_plans, &output)),
        output_mode,
        cover_sources,
        originals: originals_root.map(|root| (unconverted_rows, root)),
        ready_rows: rows,
        existing: job_settings.existing_output,
        direction: job_settings.direction,
        export_data_files: job_settings.export_data_files,
    };

    let token = Arc::new(StopToken::new());
    let progress = Arc::new(SharedProgress::default());
    *app.running.borrow_mut() = Some(token.clone());
    app.stopping.set(false);
    *app.progress.borrow_mut() = Some(Default::default());
    app.error.borrow_mut().take();
    app.last.borrow_mut().take();
    app.queue.borrow_mut().begin_result_scope(scope_ids.clone());
    app.update_flow(|f| f.run_started());
    super::sync(app);

    let a = app.clone();
    let p = progress.clone();
    let poll = glib::timeout_add_local(Duration::from_millis(120), move || {
        let snap = p.snapshot();
        if a.progress.borrow().as_ref() != Some(&snap) {
            *a.progress.borrow_mut() = Some(snap);
            super::window::sync(&a);
            super::flow::sync(&a);
        }
        glib::ControlFlow::Continue
    });

    let a = app.clone();
    glib::spawn_future_local(async move {
        let out_mode = job.output_mode.clone();
        let covers = job.cover_sources.clone();
        let outcome = gio::spawn_blocking(move || run_job(job, progress, token))
            .await
            .unwrap_or(Outcome {
                batch: Some(Err(gettext("The conversion stopped unexpectedly."))),
                originals: None,
            });
        poll.remove();
        a.running.borrow_mut().take();
        a.stopping.set(false);
        let mut files: Vec<Value> = Vec::new();
        let mut report = ConversionReport::default();
        let mut error = None;
        match outcome.batch {
            Some(Ok(reply)) => {
                let batch_outcome = engine::batch_outcome_report(&reply, &out_mode, &covers);
                report = ConversionReport::from_outcome(&reply, &batch_outcome);
                files.extend(
                    reply["report_data"]["files"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default(),
                );
            }
            Some(Err(e)) => error = Some(e),
            None => {}
        }
        let mut originals = None;
        let mut original_files: Vec<Value> = Vec::new();
        match outcome.originals {
            Some(Ok(reply)) => {
                let n = |k: &str| reply["counts"][k].as_u64().unwrap_or(0) as usize;
                originals = Some([n("copied"), n("resumed"), n("skipped"), n("failed")]);
                report.cancelled |= reply["cancelled"] == true;
                for f in reply["report_data"]["files"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    original_files.push(f.clone());
                }
            }
            Some(Err(e)) => error = Some(e),
            None => {}
        }
        {
            let mut q = a.queue.borrow_mut();
            q.set_results(scope_ids, &files);
            if !original_files.is_empty() {
                q.apply_original_export_files(&original_files);
            }
        }
        *a.last.borrow_mut() = Some(LastRun {
            report: report.clone(),
            originals,
            output: output.clone(),
        });
        *a.error.borrow_mut() = error.clone();
        a.progress.borrow_mut().take();
        super::sync(&a);
        if let Some(e) = error {
            a.toast(&e);
        } else if report.produced() > 0 || originals.is_some_and(|o| o[0] + o[1] > 0) {
            a.toast(&fill(
                &gettext("Results are in “{folder}”."),
                &[("folder", &display_name(&output))],
            ));
        }
    });
}

pub fn stop(app: &Shared) {
    if let Some(token) = app.running.borrow().as_ref() {
        token.cancel();
        app.stopping.set(true);
    }
    super::sync(app);
}

fn launch(app: &Shared, path: &Path) {
    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
    let a = app.clone();
    launcher.launch(Some(&app.w.window), gio::Cancellable::NONE, move |r| {
        if let Err(e) = r {
            a.toast(e.message());
        }
    });
}

pub fn open_output(app: &Shared) {
    let path = app
        .last
        .borrow()
        .as_ref()
        .map(|l| l.output.clone())
        .or_else(|| app.output.borrow().clone());
    if let Some(p) = path {
        launch(app, &p);
    }
}
