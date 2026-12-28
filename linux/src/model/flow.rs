//! Thin Linux adapter over `momentstays_core::engine::workflow`, using
//! `PlatformCapabilities::linux()` so GNOME and macOS share one 5-step
//! workflow state machine, gating, recovery transitions, and copy.

use super::settings::Unconverted;
use momentstays_core::engine::direction_catalog::PlatformCapabilities;
use momentstays_core::engine::workflow::{
    WorkflowAdvanceAction, WorkflowFacts, WorkflowPrimaryAction, WorkflowState, WorkflowStep,
    WorkflowStepStatus,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Step {
    Direction = 1,
    Import,
    Features,
    Preview,
    Results,
}

impl Step {
    pub const ALL: [Step; 5] = [
        Step::Direction,
        Step::Import,
        Step::Features,
        Step::Preview,
        Step::Results,
    ];

    pub fn number(self) -> u32 {
        self.to_core().number()
    }

    pub fn to_core(self) -> WorkflowStep {
        match self {
            Step::Direction => WorkflowStep::Direction,
            Step::Import => WorkflowStep::ImportPhotos,
            Step::Features => WorkflowStep::Conversion,
            Step::Preview => WorkflowStep::Preview,
            Step::Results => WorkflowStep::Results,
        }
    }

    pub fn from_core(step: WorkflowStep) -> Step {
        match step {
            WorkflowStep::Direction => Step::Direction,
            WorkflowStep::ImportPhotos => Step::Import,
            WorkflowStep::Conversion => Step::Features,
            WorkflowStep::Preview => Step::Preview,
            WorkflowStep::Results => Step::Results,
        }
    }

    pub fn title(self) -> &'static str {
        self.to_core().title()
    }

    pub fn detail(self) -> &'static str {
        self.to_core().detail()
    }
}

/// Everything the gating reads, sampled from the Linux app state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// A direction card was chosen (macOS `migrationTargetConfirmed`).
    pub target_confirmed: bool,
    /// Scanning sources (macOS `isBusy` while scanning; `scanComplete` false).
    pub scanning: bool,
    /// A conversion or unchanged export runs (macOS `executionActive`).
    pub running: bool,
    /// Stop was requested and the run is winding down.
    pub stopping: bool,
    pub items: usize,
    /// The user deselected everything (explicit selection, 0 selected).
    pub explicit_empty: bool,
    /// Photos in this run's scope.
    pub scope: usize,
    /// Photos expected to run, and the rest of the scope.
    pub ready: usize,
    pub unconverted: usize,
    pub unconverted_export: Unconverted,
    /// A separate folder was chosen for unchanged exports.
    pub unconverted_output: bool,
    /// The output location was chosen (macOS `outputIsChosen`).
    pub output_chosen: bool,
    /// A finished run left a report or result summary.
    pub has_results: bool,
    /// Only stills that need missing dates (macOS `isTimeOnlyWorkspace`).
    pub time_only: bool,
}

impl Facts {
    fn to_core(&self) -> WorkflowFacts {
        WorkflowFacts {
            capabilities: PlatformCapabilities::linux(),
            target_confirmed: self.target_confirmed,
            scan_complete: !self.scanning,
            is_busy: self.scanning || self.running,
            execution_active: self.running,
            stopping: self.stopping,
            sharing: false,
            items_count: self.items,
            explicit_empty: self.explicit_empty,
            scope_count: self.scope,
            ready_count: self.ready,
            unconverted_count: self.unconverted,
            unconverted_export_enabled: self.unconverted_export != Unconverted::None,
            unconverted_needs_folder: self.unconverted_export == Unconverted::SeparateLocation,
            unconverted_output_set: self.unconverted_output,
            output_chosen: self.output_chosen,
            has_results: self.has_results,
            is_time_only_workspace: self.time_only,
        }
    }

    /// macOS `canContinueImport`.
    pub fn can_continue_import(&self) -> bool {
        self.to_core().can_continue_import()
    }

    /// macOS `canReviewMigration`.
    pub fn can_review(&self) -> bool {
        self.to_core().can_review()
    }

    /// macOS `canApproveMigration`.
    pub fn can_approve(&self) -> bool {
        self.to_core().can_approve()
    }
}

/// What the primary button does when pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Advance {
    Go(Step),
    /// Ask for the output location first (macOS output-location popover).
    ChooseOutput,
    /// Approve the plan and run it; the flow moves to Results.
    Start,
}

impl Advance {
    fn from_core(action: WorkflowAdvanceAction) -> Advance {
        match action {
            WorkflowAdvanceAction::GoToStep(step) => Advance::Go(Step::from_core(step)),
            WorkflowAdvanceAction::ChooseOutput => Advance::ChooseOutput,
            WorkflowAdvanceAction::ApproveAndStart => Advance::Start,
        }
    }
}

/// The primary button state returned by `core`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Primary {
    /// Core zh-Hans message text (translate via `crate::i18n::core_text`).
    pub title: String,
    /// The Stop button replaces the primary action while busy.
    pub stop: bool,
    pub enabled: bool,
}

impl From<WorkflowPrimaryAction> for Primary {
    fn from(value: WorkflowPrimaryAction) -> Self {
        Primary {
            title: value.title,
            stop: value.is_stop,
            enabled: value.enabled,
        }
    }
}

/// How a step reads in the step list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepStatus {
    Current,
    View,
    Upcoming,
}

impl StepStatus {
    fn from_core(status: WorkflowStepStatus) -> StepStatus {
        match status {
            WorkflowStepStatus::Current => StepStatus::Current,
            WorkflowStepStatus::View => StepStatus::View,
            WorkflowStepStatus::Upcoming => StepStatus::Upcoming,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            StepStatus::Current => WorkflowStepStatus::Current.title(),
            StepStatus::View => WorkflowStepStatus::View.title(),
            StepStatus::Upcoming => WorkflowStepStatus::Upcoming.title(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flow {
    inner: WorkflowState,
}

impl Flow {
    pub fn step(&self) -> Step {
        Step::from_core(self.inner.step())
    }

    #[cfg(test)]
    pub fn furthest(&self) -> Step {
        Step::from_core(self.inner.furthest())
    }

    /// Move to `step` (macOS `workspaceStep = …`; raises `furthest`).
    pub fn set_step(&mut self, step: Step) {
        self.inner.set_step(step.to_core());
    }

    pub fn can_visit(&self, step: Step, f: &Facts) -> bool {
        self.inner.can_visit(step.to_core(), &f.to_core())
    }

    pub fn status(&self, step: Step, f: &Facts) -> StepStatus {
        StepStatus::from_core(self.inner.step_status(step.to_core(), &f.to_core()))
    }

    /// Click on a step in the list.
    pub fn visit(&mut self, step: Step, f: &Facts) -> bool {
        self.inner.visit(step.to_core(), &f.to_core())
    }

    /// The Back button: skip steps whose prerequisites no longer hold
    /// instead of reopening them.
    pub fn back_target(&self, f: &Facts) -> Option<Step> {
        self.inner.previous_step(&f.to_core()).map(Step::from_core)
    }

    pub fn can_go_back(&self) -> bool {
        self.inner.can_go_back()
    }

    pub fn back(&mut self, f: &Facts) -> bool {
        self.inner.go_back(&f.to_core())
    }

    pub fn can_advance(&self, f: &Facts) -> bool {
        self.inner.can_advance(&f.to_core())
    }

    /// The primary button. Moves the flow except for `ChooseOutput` and
    /// `Start`, which the caller completes (choose a folder; start the run
    /// and call [`Flow::run_started`]).
    pub fn advance(&mut self, f: &Facts) -> Option<Advance> {
        self.inner.advance(&f.to_core()).map(Advance::from_core)
    }

    pub fn primary(&self, f: &Facts) -> Primary {
        self.inner.primary_action(&f.to_core()).into()
    }

    /// The hint under the command bar (core zh-Hans text; render with `i18n::core_text`).
    pub fn hint(&self, f: &Facts, scanning_sources: bool) -> String {
        let mut core_facts = f.to_core();
        if scanning_sources {
            core_facts.is_busy = true;
        }
        self.inner.primary_action_hint(&core_facts)
    }

    // ---- Recovery (macOS `onChange` handlers) -------------------------

    /// A run began converting: show its results.
    pub fn run_started(&mut self) {
        self.inner.run_started();
    }

    /// Every source was removed while no run is active.
    pub fn sources_emptied(&mut self, f: &Facts) {
        self.inner.sources_emptied(&f.to_core());
    }

    /// A new route re-plans the queue; steps 3–5 of the old route are stale.
    pub fn direction_changed(&mut self, f: &Facts) {
        self.inner.direction_changed(&f.to_core());
    }

    /// Export Settings from the menu opens the step that holds them.
    pub fn open_settings(&mut self, f: &Facts) {
        self.inner.open_settings(&f.to_core());
    }

    /// Preview Export… from the queue's status bar.
    pub fn open_review(&mut self, f: &Facts) {
        self.inner.open_review(&f.to_core());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_facts() -> Facts {
        Facts {
            target_confirmed: true,
            items: 3,
            scope: 3,
            ready: 2,
            unconverted: 1,
            ..Facts::default()
        }
    }

    #[test]
    fn steps_have_core_names_and_numbers() {
        let titles: Vec<_> = Step::ALL.iter().map(|s| s.title()).collect();
        assert_eq!(
            titles,
            [
                "转换方向",
                "导入照片",
                "选择转换特性",
                "导出预览",
                "执行结果"
            ]
        );
        assert_eq!(Step::Results.number(), 5);
    }

    #[test]
    fn nothing_opens_before_a_direction_is_chosen() {
        let flow = Flow::default();
        let f = Facts::default();
        assert!(flow.can_visit(Step::Direction, &f));
        for step in [Step::Import, Step::Features, Step::Preview, Step::Results] {
            assert!(!flow.can_visit(step, &f), "{step:?}");
        }
        assert!(!flow.can_advance(&f));
        assert_eq!(flow.hint(&f, false), "请选择左侧的方向卡片");
        assert!(!flow.can_go_back());
    }

    #[test]
    fn direction_then_import_gates_on_photos() {
        let mut flow = Flow::default();
        let mut f = Facts {
            target_confirmed: true,
            ..Facts::default()
        };
        assert_eq!(flow.primary(&f).title, "导入照片");
        assert_eq!(flow.advance(&f), Some(Advance::Go(Step::Import)));
        assert!(!flow.can_advance(&f));
        assert_eq!(flow.hint(&f, false), "添加照片后选择本轮范围");
        f.scanning = true;
        assert_eq!(flow.hint(&f, true), "正在识别来源，请稍候");
        assert!(flow.primary(&f).stop);
        assert!(!flow.can_visit(Step::Features, &f));
        f = ready_facts();
        assert!(flow.can_advance(&f));
        assert_eq!(flow.hint(&f, false), "本轮 3 张，筛选不改变选择");
        assert_eq!(flow.advance(&f), Some(Advance::Go(Step::Features)));
        assert_eq!(flow.primary(&f).title, "预览导出");
    }

    #[test]
    fn empty_explicit_selection_blocks_features_and_preview() {
        let mut flow = Flow::default();
        flow.set_step(Step::Import);
        let f = Facts {
            explicit_empty: true,
            ..ready_facts()
        };
        assert!(!flow.can_advance(&f));
        assert!(!flow.can_visit(Step::Features, &f));
        assert!(!flow.can_visit(Step::Preview, &f));
        assert_eq!(flow.hint(&f, false), "已选 0 张，请重新勾选照片");
    }

    #[test]
    fn preview_asks_for_output_then_runs() {
        let mut flow = Flow::default();
        flow.set_step(Step::Preview);
        let mut f = ready_facts();
        let p = flow.primary(&f);
        assert_eq!((p.title.as_str(), p.enabled), ("选择输出位置…", true));
        assert_eq!(flow.advance(&f), Some(Advance::ChooseOutput));
        assert_eq!(flow.step(), Step::Preview);
        f.output_chosen = true;
        let p = flow.primary(&f);
        assert_eq!(p.title, "开始执行 2 张");
        assert_eq!(flow.advance(&f), Some(Advance::Start));
        f.unconverted_export = Unconverted::SeparateLocation;
        assert!(!flow.can_advance(&f));
        assert_eq!(flow.hint(&f, false), "请选择原样导出目录");
        f.unconverted_output = true;
        assert!(flow.can_advance(&f));
    }

    #[test]
    fn nothing_ready_needs_unchanged_export() {
        let mut flow = Flow::default();
        flow.set_step(Step::Preview);
        let mut f = Facts {
            ready: 0,
            output_chosen: true,
            ..ready_facts()
        };
        assert!(!flow.can_advance(&f));
        f.unconverted_export = Unconverted::SameLocation;
        let p = flow.primary(&f);
        assert_eq!((p.title.as_str(), p.enabled), ("原样导出 1 张", true));
    }

    #[test]
    fn running_freezes_and_keeps_visited_steps_browsable() {
        let mut flow = Flow::default();
        flow.set_step(Step::Preview);
        flow.run_started();
        assert_eq!(flow.step(), Step::Results);
        let f = Facts {
            target_confirmed: true,
            running: true,
            ..Facts::default()
        };
        assert!(flow.can_visit(Step::Features, &f));
        assert!(flow.can_visit(Step::Preview, &f));
        let p = flow.primary(&f);
        assert!(p.stop && p.enabled && p.title == "停止");
        let stopping = Facts {
            stopping: true,
            ..f.clone()
        };
        assert_eq!(flow.primary(&stopping).title, "停止中");
        assert!(!flow.primary(&stopping).enabled);
        assert_eq!(flow.hint(&stopping, false), "等待安全停止");
        assert!(!flow.can_advance(&f));
    }

    #[test]
    fn back_skips_steps_that_no_longer_hold() {
        let mut flow = Flow::default();
        flow.set_step(Step::Results);
        let f = Facts {
            explicit_empty: true,
            has_results: true,
            ..ready_facts()
        };
        assert_eq!(flow.back_target(&f), Some(Step::Import));
        assert!(flow.back(&f));
        assert_eq!(flow.step(), Step::Import);
        assert!(flow.back(&f));
        assert_eq!(flow.step(), Step::Direction);
        assert!(!flow.back(&f));
    }

    #[test]
    fn results_return_to_import() {
        let mut flow = Flow::default();
        flow.set_step(Step::Results);
        let f = Facts {
            has_results: true,
            ..ready_facts()
        };
        assert_eq!(flow.primary(&f).title, "返回导入照片");
        assert_eq!(flow.advance(&f), Some(Advance::Go(Step::Import)));
        assert!(flow.can_visit(Step::Results, &f));
        assert_eq!(flow.status(Step::Results, &f), StepStatus::View);
        assert_eq!(flow.status(Step::Import, &f), StepStatus::Current);
    }

    #[test]
    fn direction_change_and_emptied_sources_recover_correctly() {
        let mut flow = Flow::default();
        flow.set_step(Step::Preview);
        let f = ready_facts();
        flow.direction_changed(&f);
        assert_eq!((flow.step(), flow.furthest()), (Step::Import, Step::Import));

        flow.set_step(Step::Features);
        flow.sources_emptied(&Facts {
            target_confirmed: true,
            ..Facts::default()
        });
        assert_eq!(flow.step(), Step::Import);
        flow.sources_emptied(&Facts::default());
        assert_eq!(flow.step(), Step::Direction);
    }
}
