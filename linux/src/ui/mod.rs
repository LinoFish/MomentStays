//! GTK 4 / libadwaita user interface, laid out and wired 1:1 with the macOS app.
//!
//! The window is an `AdwOverlaySplitView` with the 5-step workflow column as
//! its end sidebar; each column is an `AdwToolbarView` whose `AdwHeaderBar`
//! shares the top row. All workspace planning, selection rules, burst checks,
//! and batch reporting come straight from `momentstays-core`.

mod burst;
mod cover;
mod direction;
mod flow;
mod inspector;
mod motion_preview;
mod queue;
mod queue_delta;
mod report;
mod run;
mod sources;
mod thumbs;
mod window;

use crate::model::flow::{Facts, Flow};
use crate::model::plan::{BurstGroup, PlanInputs, WorkspacePlan};
use crate::model::queue::{Base, Queue};
use crate::model::settings::{Direction, ExportSettings, Unconverted};
use crate::model::sources::Sources;
use crate::model::summary::{ConversionReport, ProgressSnapshot};
use gtk::{gio, glib};
use momentstays_core::engine::inspection_cache::InspectionCache;
use momentstays_core::engine::StopToken;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

pub use window::{about, build};

/// Widgets the handlers update.
pub(crate) struct Widgets {
    pub window: adw::ApplicationWindow,
    pub toasts: adw::ToastOverlay,
    pub canvas: window::Canvas,
    pub queue: queue::QueueView,
    pub inspector: inspector::Inspector,
    pub direction: direction::DirectionCanvas,
    pub flow: flow::FlowColumn,
}

/// The finished run shown in step 5.
#[derive(Clone, Debug, Default)]
pub(crate) struct LastRun {
    pub report: ConversionReport,
    /// Unchanged export counts (copied, resumed, skipped, failed), if any ran.
    pub originals: Option<[usize; 4]>,
    pub output: PathBuf,
}

/// Application state plus widgets. Single window, kept for the app's life.
pub(crate) struct App {
    pub w: Widgets,
    pub cache: Arc<InspectionCache>,
    pub sources: RefCell<Sources>,
    pub queue: RefCell<Queue>,
    pub settings: RefCell<ExportSettings>,
    pub last_options_sig: RefCell<Value>,
    pub plan: RefCell<WorkspacePlan>,
    pub flow: Cell<Flow>,
    /// A direction card was chosen (macOS `migrationTargetConfirmed`).
    pub target_confirmed: Cell<bool>,
    pub show_experimental: Cell<bool>,
    pub unconverted: Cell<Unconverted>,
    /// The location remembered while unchanged export is off.
    pub unconverted_location: Cell<Unconverted>,
    pub unconverted_output: RefCell<Option<PathBuf>>,
    pub output: RefCell<Option<PathBuf>>,
    pub output_by_direction: RefCell<HashMap<Direction, Option<PathBuf>>>,
    pub groups: RefCell<Vec<BurstGroup>>,
    pub groups_revision: Cell<u64>,
    pub expanded_burst_groups: RefCell<HashSet<String>>,
    /// Cached `preview-cover` capability check: path -> (manual_signature, has_candidates).
    pub cover_caps: RefCell<HashMap<String, (String, Option<bool>)>>,
    /// Bumped by every scan; a finished scan only applies if it is current.
    pub scan_generation: Cell<u64>,
    pub scan_complete: Cell<bool>,
    pub scanning: Cell<bool>,
    pub scan_token: RefCell<Option<Arc<StopToken>>>,
    pub running: RefCell<Option<Arc<StopToken>>>,
    pub stopping: Cell<bool>,
    pub progress: RefCell<Option<ProgressSnapshot>>,
    pub last: RefCell<Option<LastRun>>,
    pub error: RefCell<Option<String>>,
    pub monitors: RefCell<HashMap<PathBuf, gio::FileMonitor>>,
    pub rescan_timer: RefCell<Option<glib::SourceId>>,
    /// Set while widgets are refilled, so their signals do not write back.
    pub binding: Cell<bool>,
    pub thumbs: Rc<thumbs::Thumbnails>,
    pub prefers_grid: Cell<bool>,
    pub search_expanded: Cell<bool>,
    /// What the current step panel was built from; rebuilt when it changes.
    pub panel_key: RefCell<String>,
    pub time_zone: String,
}

impl App {
    pub fn toast(&self, text: &str) {
        let toast = adw::Toast::new(text);
        toast.set_timeout(5);
        self.w.toasts.add_toast(toast);
    }

    /// A conversion or unchanged export runs (macOS `executionActive`).
    pub fn busy(&self) -> bool {
        self.running.borrow().is_some()
    }

    /// The browser's base for the current step.
    pub fn base(&self) -> Base {
        match self.flow.get().step() {
            crate::model::flow::Step::Preview => Base::Scope,
            crate::model::flow::Step::Results => Base::Results,
            _ => Base::All,
        }
    }

    pub fn refresh_plan(&self) {
        let queue = self.queue.borrow();
        let settings = self.settings.borrow();
        let groups = self.groups.borrow();
        self.plan.borrow_mut().refresh(PlanInputs {
            queue: &queue,
            settings: &settings,
            groups: &groups,
            groups_revision: self.groups_revision.get(),
            unconverted: self.unconverted.get(),
            unconverted_output_set: self.unconverted_output.borrow().is_some(),
            target_confirmed: self.target_confirmed.get(),
            scan_complete: self.scan_complete.get(),
            is_busy: self.busy() || self.scanning.get(),
            output_chosen: self.output.borrow().is_some(),
            default_time_zone: &self.time_zone,
        });
    }

    pub fn with_plan<R>(&self, f: impl FnOnce(&WorkspacePlan) -> R) -> R {
        let plan = self.plan.borrow();
        f(&plan)
    }

    /// Mutate settings, normalize via core, and clear stale results when
    /// effective output options change (macOS `updateSettings`).
    pub fn update_settings(&self, f: impl FnOnce(&mut ExportSettings)) {
        let (changed, direction_changed, prev_dir, next_dir) = {
            let mut s = self.settings.borrow_mut();
            let prev_dir = s.direction;
            f(&mut s);
            s.normalize();
            let sig = s.options_signature();
            let changed = *self.last_options_sig.borrow() != sig;
            if changed {
                *self.last_options_sig.borrow_mut() = sig;
            }
            (changed, s.direction != prev_dir, prev_dir, s.direction)
        };
        if direction_changed {
            self.cover_caps.borrow_mut().clear();
            self.unconverted.set(Unconverted::None);
            *self.unconverted_output.borrow_mut() = None;
            let current_out = self.output.borrow().clone();
            self.output_by_direction
                .borrow_mut()
                .insert(prev_dir, current_out);
            let restored = self
                .output_by_direction
                .borrow()
                .get(&next_dir)
                .cloned()
                .flatten();
            *self.output.borrow_mut() = restored;
        }
        if changed {
            *self.last.borrow_mut() = None;
            self.queue.borrow_mut().clear_results();
        }
    }

    pub fn facts(&self) -> Facts {
        let (scope, ready, unconverted, time_only) = self.with_plan(|p| {
            (
                p.scope_indices().len(),
                p.ready_indices().len(),
                p.unconverted_indices().len(),
                p.is_time_only_workspace,
            )
        });
        let queue = self.queue.borrow();
        Facts {
            target_confirmed: self.target_confirmed.get(),
            scanning: self.scanning.get(),
            running: self.busy(),
            stopping: self.stopping.get(),
            items: queue.len(),
            explicit_empty: queue.has_explicit_selection() && queue.selected_count() == 0,
            scope,
            ready,
            unconverted,
            unconverted_export: self.unconverted.get(),
            unconverted_output: self.unconverted_output.borrow().is_some(),
            output_chosen: self.output.borrow().is_some(),
            has_results: self.last.borrow().is_some() || queue.has_results(),
            time_only,
        }
    }

    pub fn update_flow(&self, f: impl FnOnce(&mut Flow)) {
        let mut flow = self.flow.get();
        f(&mut flow);
        self.flow.set(flow);
    }

    pub fn has_cover_candidates(&self, id: &str, signature: &str) -> bool {
        self.settings.borrow().direction == Direction::ToApple
            && self
                .cover_caps
                .borrow()
                .get(id)
                .is_some_and(|(sig, avail)| sig == signature && *avail == Some(true))
    }

    pub fn has_cover_candidates_for(&self, item: &crate::model::queue::PhotoItem) -> bool {
        if self.settings.borrow().direction != Direction::ToApple {
            return false;
        }
        if let Some(available) = item.has_cover_candidates {
            return available;
        }
        self.has_cover_candidates(&item.id, &item.manual_signature())
    }
}

pub(crate) type Shared = Rc<App>;

/// Bring the core-backed plan and every view up to date with the state.
pub(crate) fn sync(app: &Shared) {
    app.refresh_plan();
    queue::refresh(app);
    inspector::show(app);
    flow::sync(app);
    window::sync(app);
}
