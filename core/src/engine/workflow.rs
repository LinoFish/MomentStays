//! Five-step wizard workflow state machine shared across macOS, Linux, and CLI/headless hosts.
//!
//! Models step reachability (`can_visit` / `visitable_steps`), back-step calculation
//! (`previous_step`), advance eligibility and action (`can_advance` / `advance_action`),
//! recovery transitions (`run_started`, `sources_emptied`, `direction_changed`,
//! `open_settings`, `open_review`), primary action title/state, and bottom guidance hint.

use crate::engine::direction_catalog::PlatformCapabilities;
use crate::{Error, Result};
use serde_json::{json, Value};

const STEP_DIRECTION_TITLE: &str = "转换方向";
const STEP_IMPORT_TITLE: &str = "导入照片";
const STEP_CONVERSION_TITLE: &str = "选择转换特性";
const STEP_PREVIEW_TITLE: &str = "导出预览";
const STEP_RESULTS_TITLE: &str = "执行结果";

const STEP_DIRECTION_DETAIL: &str = "选择来源与目标，确定可导入范围";
const STEP_IMPORT_DETAIL: &str = "添加照片，确定本轮范围";
const STEP_CONVERSION_DETAIL: &str = "选择本轮要处理的照片特性";
const STEP_PREVIEW_DETAIL: &str = "检查预计输出，选择导出位置";
const STEP_RESULTS_DETAIL: &str = "查看执行进度与逐项结果";

const STATUS_CURRENT: &str = "当前";
const STATUS_VIEW: &str = "可查看";
const STATUS_UPCOMING: &str = "待进行";

const PRIMARY_STOP: &str = "停止";
const PRIMARY_STOPPING: &str = "停止中";
const PRIMARY_PREVIEW_EXPORT: &str = "预览导出";
const PRIMARY_CHOOSE_OUTPUT: &str = "选择输出位置…";
const PRIMARY_BACK_TO_IMPORT: &str = "返回导入照片";

const HINT_STOPPING: &str = "等待安全停止";
const HINT_RUNNING_FROZEN: &str = "任务已冻结，可只读浏览前面的步骤";
const HINT_EXPLICIT_EMPTY: &str = "已选 0 张，请重新勾选照片";
const HINT_DIRECTION_SELECTED: &str = "方向已选，下一步导入照片";
const HINT_CHOOSE_DIRECTION: &str = "请选择左侧的方向卡片";
const HINT_SCANNING_SOURCES: &str = "正在识别来源，请稍候";
const HINT_ADD_PHOTOS: &str = "添加照片后选择本轮范围";
const HINT_TIME_ONLY: &str = "仅补缺照片时间；原照片格式保持不变";
const HINT_CHOOSE_FEATURES: &str = "只选择本轮处理特性，转换方向在第一步更改";
const HINT_CHOOSE_OUTPUT: &str = "请选择本轮输出位置";
const HINT_CHOOSE_UNCHANGED_FOLDER: &str = "请选择原样导出目录";
const HINT_READY_TO_RUN: &str = "按本轮就绪范围执行，预估不代表实际成功";
const HINT_RESULTS_RETURN: &str = "保留本轮结果，可返回查看照片";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkflowStep {
    Direction = 1,
    ImportPhotos,
    Conversion,
    Preview,
    Results,
}

impl WorkflowStep {
    pub const ALL: [WorkflowStep; 5] = [
        WorkflowStep::Direction,
        WorkflowStep::ImportPhotos,
        WorkflowStep::Conversion,
        WorkflowStep::Preview,
        WorkflowStep::Results,
    ];

    pub const fn number(self) -> u32 {
        self as u32
    }

    pub fn from_number(n: u32) -> Option<Self> {
        Self::ALL.get((n as usize).checked_sub(1)?).copied()
    }

    pub const fn code(self) -> &'static str {
        match self {
            WorkflowStep::Direction => "direction",
            WorkflowStep::ImportPhotos => "import_photos",
            WorkflowStep::Conversion => "conversion",
            WorkflowStep::Preview => "preview",
            WorkflowStep::Results => "results",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "direction" => Some(WorkflowStep::Direction),
            "import_photos" | "importPhotos" | "import" => Some(WorkflowStep::ImportPhotos),
            "conversion" | "features" => Some(WorkflowStep::Conversion),
            "preview" => Some(WorkflowStep::Preview),
            "results" => Some(WorkflowStep::Results),
            _ => None,
        }
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        if let Some(s) = v.as_str() {
            return Self::from_code(s);
        }
        v.as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .and_then(Self::from_number)
    }

    pub const fn title(self) -> &'static str {
        match self {
            WorkflowStep::Direction => STEP_DIRECTION_TITLE,
            WorkflowStep::ImportPhotos => STEP_IMPORT_TITLE,
            WorkflowStep::Conversion => STEP_CONVERSION_TITLE,
            WorkflowStep::Preview => STEP_PREVIEW_TITLE,
            WorkflowStep::Results => STEP_RESULTS_TITLE,
        }
    }

    pub const fn detail(self) -> &'static str {
        match self {
            WorkflowStep::Direction => STEP_DIRECTION_DETAIL,
            WorkflowStep::ImportPhotos => STEP_IMPORT_DETAIL,
            WorkflowStep::Conversion => STEP_CONVERSION_DETAIL,
            WorkflowStep::Preview => STEP_PREVIEW_DETAIL,
            WorkflowStep::Results => STEP_RESULTS_DETAIL,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowStepStatus {
    Current,
    View,
    Upcoming,
}

impl WorkflowStepStatus {
    pub const fn code(self) -> &'static str {
        match self {
            WorkflowStepStatus::Current => "current",
            WorkflowStepStatus::View => "view",
            WorkflowStepStatus::Upcoming => "upcoming",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            WorkflowStepStatus::Current => STATUS_CURRENT,
            WorkflowStepStatus::View => STATUS_VIEW,
            WorkflowStepStatus::Upcoming => STATUS_UPCOMING,
        }
    }
}

/// Pure facts sampled from the workspace state and plan used to evaluate the 5-step workflow.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkflowFacts {
    pub capabilities: PlatformCapabilities,
    /// A direction card has been chosen (macOS `migrationTargetConfirmed`).
    pub target_confirmed: bool,
    /// Source scanning has completed cleanly.
    pub scan_complete: bool,
    /// True while scanning, importing from library, projecting, converting, delivering, or stopping.
    pub is_busy: bool,
    /// True while a frozen conversion / delivery / sharing execution is active.
    pub execution_active: bool,
    /// True while cancellation of a running execution is in progress.
    pub stopping: bool,
    /// True while platform sharing sheet is active (macOS only).
    pub sharing: bool,
    /// Total scanned items currently in the workspace.
    pub items_count: usize,
    /// True when the user has an explicit selection with 0 items checked.
    pub explicit_empty: bool,
    /// Photos in this run's scope (`migrationScopeItems.count`).
    pub scope_count: usize,
    /// Photos ready to convert/repair (`migrationReadyItems.count`).
    pub ready_count: usize,
    /// Photos in scope that will not be converted (`migrationUnconvertedItems.count`).
    pub unconverted_count: usize,
    /// Whether exporting unconverted originals is enabled (`unconvertedExport != .none`).
    pub unconverted_export_enabled: bool,
    /// Whether the chosen unconverted export route requires a separate output folder.
    pub unconverted_needs_folder: bool,
    /// Whether that separate unconverted output folder has been selected.
    pub unconverted_output_set: bool,
    /// Whether the primary output location has been chosen (`outputIsChosen`).
    pub output_chosen: bool,
    /// Whether a finished run has results/report/delivery summary to display.
    pub has_results: bool,
    /// Whether the current workspace only repairs missing photo capture times.
    pub is_time_only_workspace: bool,
}

impl WorkflowFacts {
    pub fn from_json(v: &Value) -> Self {
        let is_busy = v["is_busy"].as_bool().unwrap_or(false);
        let execution_active = v["execution_active"].as_bool().unwrap_or(false);
        let sharing = v["sharing"].as_bool().unwrap_or(false);
        let unconverted_export = v["unconverted_export"].as_str().unwrap_or("none");
        let unconverted_export_enabled = v["unconverted_export_enabled"]
            .as_bool()
            .unwrap_or(unconverted_export != "none");
        let unconverted_needs_folder = v["unconverted_needs_folder"]
            .as_bool()
            .unwrap_or(unconverted_export == "separateLocation");
        Self {
            capabilities: v
                .get("capabilities")
                .map(PlatformCapabilities::from_json)
                .unwrap_or_default(),
            target_confirmed: v["target_confirmed"]
                .as_bool()
                .or_else(|| v["migration_target_confirmed"].as_bool())
                .unwrap_or(false),
            scan_complete: v["scan_complete"].as_bool().unwrap_or(!is_busy),
            is_busy,
            execution_active,
            stopping: v["stopping"].as_bool().unwrap_or(false),
            sharing,
            items_count: v["items_count"].as_u64().unwrap_or(0) as usize,
            explicit_empty: v["explicit_empty"].as_bool().unwrap_or(false),
            scope_count: v["scope_count"].as_u64().unwrap_or(0) as usize,
            ready_count: v["ready_count"].as_u64().unwrap_or(0) as usize,
            unconverted_count: v["unconverted_count"].as_u64().unwrap_or(0) as usize,
            unconverted_export_enabled,
            unconverted_needs_folder,
            unconverted_output_set: v["unconverted_output_set"].as_bool().unwrap_or(false),
            output_chosen: v["output_chosen"]
                .as_bool()
                .or_else(|| v["output_is_chosen"].as_bool())
                .unwrap_or(false),
            has_results: v["has_results"].as_bool().unwrap_or(false),
            is_time_only_workspace: v["is_time_only_workspace"].as_bool().unwrap_or(false),
        }
    }

    pub const fn can_continue_import(&self) -> bool {
        self.target_confirmed
            && !self.is_busy
            && !self.sharing
            && self.items_count > 0
            && !self.explicit_empty
    }

    pub const fn can_review(&self) -> bool {
        self.target_confirmed
            && self.scan_complete
            && !self.is_busy
            && !self.sharing
            && self.items_count > 0
            && !self.explicit_empty
    }

    pub const fn can_approve(&self) -> bool {
        self.can_review()
            && self.output_chosen
            && (!self.unconverted_needs_folder || self.unconverted_output_set)
            && (self.ready_count > 0
                || (self.unconverted_export_enabled && self.unconverted_count > 0))
    }

    pub const fn is_stop_active(&self) -> bool {
        self.is_busy || self.sharing
    }
}

/// What pressing the primary command button should do when not in Stop mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowAdvanceAction {
    GoToStep(WorkflowStep),
    /// Prompt the user to choose an output destination (macOS popover / Linux folder chooser).
    ChooseOutput,
    /// Approve the reviewed plan and start execution (moving to Results if started).
    ApproveAndStart,
}

impl WorkflowAdvanceAction {
    pub fn to_json(self) -> Value {
        match self {
            WorkflowAdvanceAction::GoToStep(step) => json!({
                "kind": "go_to_step",
                "step": step.code(),
            }),
            WorkflowAdvanceAction::ChooseOutput => json!({
                "kind": "choose_output",
            }),
            WorkflowAdvanceAction::ApproveAndStart => json!({
                "kind": "approve_and_start",
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowPrimaryAction {
    pub title: String,
    pub count: Option<usize>,
    pub is_stop: bool,
    pub enabled: bool,
}

impl WorkflowPrimaryAction {
    pub fn to_json(&self) -> Value {
        json!({
            "title": self.title,
            "count": self.count,
            "is_stop": self.is_stop,
            "enabled": self.enabled,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkflowStepDecision {
    pub step: WorkflowStep,
    pub can_visit: bool,
    pub status: WorkflowStepStatus,
}

impl WorkflowStepDecision {
    pub fn to_json(self) -> Value {
        json!({
            "step": self.step.code(),
            "number": self.step.number(),
            "title": self.step.title(),
            "detail": self.step.detail(),
            "can_visit": self.can_visit,
            "status": self.status.code(),
            "status_title": self.status.title(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowDecision {
    pub step: WorkflowStep,
    pub furthest_step: WorkflowStep,
    pub steps: [WorkflowStepDecision; 5],
    pub visitable_steps: Vec<WorkflowStep>,
    pub can_go_back: bool,
    pub previous_step: Option<WorkflowStep>,
    pub can_continue_import: bool,
    pub can_review: bool,
    pub can_approve: bool,
    pub can_advance: bool,
    pub can_shortcut_start: bool,
    pub advance_action: Option<WorkflowAdvanceAction>,
    pub primary_action: WorkflowPrimaryAction,
    pub primary_action_hint: String,
}

impl WorkflowDecision {
    pub fn to_json(&self) -> Value {
        json!({
            "step": self.step.code(),
            "step_number": self.step.number(),
            "furthest_step": self.furthest_step.code(),
            "furthest_step_number": self.furthest_step.number(),
            "steps": self.steps.iter().map(|s| s.to_json()).collect::<Vec<_>>(),
            "visitable_steps": self.visitable_steps.iter().map(|s| s.code()).collect::<Vec<_>>(),
            "can_go_back": self.can_go_back,
            "previous_step": self.previous_step.map(WorkflowStep::code),
            "can_continue_import": self.can_continue_import,
            "can_review": self.can_review,
            "can_approve": self.can_approve,
            "can_advance": self.can_advance,
            "can_shortcut_start": self.can_shortcut_start,
            "advance_action": self.advance_action.map(WorkflowAdvanceAction::to_json),
            "primary_action": self.primary_action.to_json(),
            "primary_action_title": self.primary_action.title,
            "primary_action_hint": self.primary_action_hint,
        })
    }
}

/// Stateful 5-step wizard cursor (`step` + `furthest`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkflowState {
    step: WorkflowStep,
    furthest: WorkflowStep,
}

impl Default for WorkflowState {
    fn default() -> Self {
        Self {
            step: WorkflowStep::Direction,
            furthest: WorkflowStep::Direction,
        }
    }
}

impl WorkflowState {
    pub fn new(step: WorkflowStep, furthest: WorkflowStep) -> Self {
        Self {
            step,
            furthest: if furthest > step { furthest } else { step },
        }
    }

    pub const fn step(self) -> WorkflowStep {
        self.step
    }

    pub const fn furthest(self) -> WorkflowStep {
        self.furthest
    }

    /// Move to `step` and advance `furthest` monotonically.
    pub fn set_step(&mut self, step: WorkflowStep) {
        self.step = step;
        if step > self.furthest {
            self.furthest = step;
        }
    }

    /// Synchronize cursor and furthest watermark from external state.
    pub fn sync(&mut self, step: WorkflowStep, furthest: WorkflowStep) {
        self.step = step;
        self.furthest = if furthest > step { furthest } else { step };
    }

    /// Steps 3 and 4 require a valid scope now; `furthest` only keeps previously visited
    /// steps browsable read-only while a frozen execution is active, so an emptied
    /// selection or rescan can never reopen a stale plan.
    pub fn can_visit(&self, step: WorkflowStep, facts: &WorkflowFacts) -> bool {
        let visited_while_running = facts.execution_active && self.furthest >= step;
        match step {
            WorkflowStep::Direction => true,
            WorkflowStep::ImportPhotos => facts.target_confirmed,
            WorkflowStep::Conversion => {
                facts.target_confirmed && (facts.can_continue_import() || visited_while_running)
            }
            WorkflowStep::Preview => {
                facts.target_confirmed && (facts.can_review() || visited_while_running)
            }
            WorkflowStep::Results => {
                facts.execution_active || facts.has_results || self.step == WorkflowStep::Results
            }
        }
    }

    pub fn visitable_steps(&self, facts: &WorkflowFacts) -> Vec<WorkflowStep> {
        WorkflowStep::ALL
            .into_iter()
            .filter(|&s| self.can_visit(s, facts))
            .collect()
    }

    pub fn step_status(&self, step: WorkflowStep, facts: &WorkflowFacts) -> WorkflowStepStatus {
        if self.step == step {
            WorkflowStepStatus::Current
        } else if self.can_visit(step, facts) {
            WorkflowStepStatus::View
        } else {
            WorkflowStepStatus::Upcoming
        }
    }

    /// Navigate to `step` if reachable.
    pub fn visit(&mut self, step: WorkflowStep, facts: &WorkflowFacts) -> bool {
        if !self.can_visit(step, facts) {
            return false;
        }
        self.set_step(step);
        true
    }

    pub const fn can_go_back(&self) -> bool {
        !matches!(self.step, WorkflowStep::Direction)
    }

    /// Back target: skip steps whose prerequisites no longer hold instead of reopening them.
    pub fn previous_step(&self, facts: &WorkflowFacts) -> Option<WorkflowStep> {
        let mut n = self.step.number().checked_sub(1)?;
        while let Some(step) = WorkflowStep::from_number(n) {
            if self.can_visit(step, facts) {
                return Some(step);
            }
            n = n.checked_sub(1)?;
        }
        None
    }

    pub fn go_back(&mut self, facts: &WorkflowFacts) -> bool {
        match self.previous_step(facts) {
            Some(prev) => {
                self.step = prev;
                true
            }
            None => false,
        }
    }

    pub fn can_advance(&self, facts: &WorkflowFacts) -> bool {
        match self.step {
            WorkflowStep::Direction => facts.target_confirmed && !facts.execution_active,
            WorkflowStep::ImportPhotos => facts.can_continue_import(),
            WorkflowStep::Conversion => facts.can_review(),
            WorkflowStep::Preview => {
                if facts.output_chosen {
                    facts.can_approve()
                } else {
                    facts.can_review()
                }
            }
            WorkflowStep::Results => !facts.is_busy && !facts.sharing,
        }
    }

    /// Whether the keyboard shortcut (e.g. ⌘Return) can trigger start/preview.
    pub fn can_shortcut_start(&self, facts: &WorkflowFacts) -> bool {
        if facts.sharing {
            return false;
        }
        match self.step {
            WorkflowStep::Preview => facts.can_approve(),
            WorkflowStep::ImportPhotos | WorkflowStep::Conversion => facts.can_review(),
            WorkflowStep::Direction | WorkflowStep::Results => false,
        }
    }

    pub fn advance_action(&self, facts: &WorkflowFacts) -> Option<WorkflowAdvanceAction> {
        if !self.can_advance(facts) {
            return None;
        }
        Some(match self.step {
            WorkflowStep::Direction => WorkflowAdvanceAction::GoToStep(WorkflowStep::ImportPhotos),
            WorkflowStep::ImportPhotos => WorkflowAdvanceAction::GoToStep(WorkflowStep::Conversion),
            WorkflowStep::Conversion => WorkflowAdvanceAction::GoToStep(WorkflowStep::Preview),
            WorkflowStep::Preview => {
                if facts.output_chosen {
                    WorkflowAdvanceAction::ApproveAndStart
                } else {
                    WorkflowAdvanceAction::ChooseOutput
                }
            }
            WorkflowStep::Results => WorkflowAdvanceAction::GoToStep(WorkflowStep::ImportPhotos),
        })
    }

    /// Execute the primary advance transition. Moves `self.step` for `GoToStep`;
    /// `ChooseOutput` and `ApproveAndStart` leave step navigation to the host
    /// (which calls [`Self::run_started`] once the run actually starts).
    pub fn advance(&mut self, facts: &WorkflowFacts) -> Option<WorkflowAdvanceAction> {
        let action = self.advance_action(facts)?;
        if let WorkflowAdvanceAction::GoToStep(next) = action {
            self.set_step(next);
        }
        Some(action)
    }

    pub fn primary_action(&self, facts: &WorkflowFacts) -> WorkflowPrimaryAction {
        if facts.is_stop_active() {
            return WorkflowPrimaryAction {
                title: if facts.stopping {
                    PRIMARY_STOPPING.to_string()
                } else {
                    PRIMARY_STOP.to_string()
                },
                count: None,
                is_stop: true,
                enabled: !facts.stopping,
            };
        }
        let (title, count) = match self.step {
            WorkflowStep::Direction => (STEP_IMPORT_TITLE.to_string(), None),
            WorkflowStep::ImportPhotos => (STEP_CONVERSION_TITLE.to_string(), None),
            WorkflowStep::Conversion => (PRIMARY_PREVIEW_EXPORT.to_string(), None),
            WorkflowStep::Preview => {
                if !facts.output_chosen {
                    (PRIMARY_CHOOSE_OUTPUT.to_string(), None)
                } else if facts.ready_count == 0 && facts.unconverted_export_enabled {
                    let count = facts.unconverted_count;
                    (format!("原样导出 {count} 张"), Some(count))
                } else {
                    let count = facts.ready_count;
                    (format!("开始执行 {count} 张"), Some(count))
                }
            }
            WorkflowStep::Results => (PRIMARY_BACK_TO_IMPORT.to_string(), None),
        };
        WorkflowPrimaryAction {
            title,
            count,
            is_stop: false,
            enabled: self.can_advance(facts),
        }
    }

    pub fn primary_action_hint(&self, facts: &WorkflowFacts) -> String {
        if facts.execution_active {
            return if facts.stopping {
                HINT_STOPPING.to_string()
            } else {
                HINT_RUNNING_FROZEN.to_string()
            };
        }
        if facts.explicit_empty {
            return HINT_EXPLICIT_EMPTY.to_string();
        }
        match self.step {
            WorkflowStep::Direction => {
                if facts.target_confirmed {
                    HINT_DIRECTION_SELECTED.to_string()
                } else {
                    HINT_CHOOSE_DIRECTION.to_string()
                }
            }
            WorkflowStep::ImportPhotos => {
                if facts.is_busy {
                    HINT_SCANNING_SOURCES.to_string()
                } else if facts.items_count == 0 {
                    HINT_ADD_PHOTOS.to_string()
                } else {
                    let count = facts.scope_count;
                    format!("本轮 {count} 张，筛选不改变选择")
                }
            }
            WorkflowStep::Conversion => {
                if facts.is_time_only_workspace {
                    HINT_TIME_ONLY.to_string()
                } else {
                    HINT_CHOOSE_FEATURES.to_string()
                }
            }
            WorkflowStep::Preview => {
                if !facts.output_chosen {
                    HINT_CHOOSE_OUTPUT.to_string()
                } else if facts.unconverted_needs_folder && !facts.unconverted_output_set {
                    HINT_CHOOSE_UNCHANGED_FOLDER.to_string()
                } else {
                    HINT_READY_TO_RUN.to_string()
                }
            }
            WorkflowStep::Results => HINT_RESULTS_RETURN.to_string(),
        }
    }

    pub fn evaluate(&self, facts: &WorkflowFacts) -> WorkflowDecision {
        let steps = WorkflowStep::ALL.map(|step| WorkflowStepDecision {
            step,
            can_visit: self.can_visit(step, facts),
            status: self.step_status(step, facts),
        });
        let visitable_steps = steps
            .iter()
            .filter(|s| s.can_visit)
            .map(|s| s.step)
            .collect();
        WorkflowDecision {
            step: self.step,
            furthest_step: self.furthest,
            steps,
            visitable_steps,
            can_go_back: self.can_go_back(),
            previous_step: self.previous_step(facts),
            can_continue_import: facts.can_continue_import(),
            can_review: facts.can_review(),
            can_approve: facts.can_approve(),
            can_advance: self.can_advance(facts),
            can_shortcut_start: self.can_shortcut_start(facts),
            advance_action: self.advance_action(facts),
            primary_action: self.primary_action(facts),
            primary_action_hint: self.primary_action_hint(facts),
        }
    }

    // ---- Lifecycle & recovery transitions ----

    /// Execution started: jump to Results and raise `furthest`.
    pub fn run_started(&mut self) {
        self.set_step(WorkflowStep::Results);
    }

    /// All sources were cleared while no execution is active.
    pub fn sources_emptied(&mut self, facts: &WorkflowFacts) {
        if facts.execution_active {
            return;
        }
        self.step = if facts.target_confirmed {
            WorkflowStep::ImportPhotos
        } else {
            WorkflowStep::Direction
        };
        self.furthest = self.step;
    }

    /// Direction switched while no execution is active: drop stale steps 3–5.
    pub fn direction_changed(&mut self, facts: &WorkflowFacts) {
        if facts.execution_active {
            return;
        }
        let floor = if facts.target_confirmed {
            WorkflowStep::ImportPhotos
        } else {
            WorkflowStep::Direction
        };
        if self.furthest > floor {
            self.furthest = floor;
        }
        if self.step > self.furthest {
            self.step = self.furthest;
        }
    }

    /// Menu / shortcut to open Export Settings: jump to the step that holds them.
    pub fn open_settings(&mut self, facts: &WorkflowFacts) {
        self.set_step(if !facts.target_confirmed {
            WorkflowStep::Direction
        } else if facts.items_count == 0 {
            WorkflowStep::ImportPhotos
        } else {
            WorkflowStep::Conversion
        });
    }

    /// Queue status bar / shortcut to open Export Preview.
    pub fn open_review(&mut self, facts: &WorkflowFacts) {
        self.set_step(if facts.can_review() {
            WorkflowStep::Preview
        } else if facts.target_confirmed {
            WorkflowStep::ImportPhotos
        } else {
            WorkflowStep::Direction
        });
    }

    /// Apply a named JSON workflow transition and return the updated state + decision.
    pub fn apply_transition(
        &mut self,
        action: &str,
        step_arg: Option<WorkflowStep>,
        facts: &WorkflowFacts,
    ) -> Result<Value> {
        let before = *self;
        let mut advance_result: Option<WorkflowAdvanceAction> = None;
        match action {
            "set_step" => {
                let target = step_arg.ok_or_else(|| Error::new("Missing workflow step"))?;
                self.set_step(target);
            }
            "visit" => {
                let target = step_arg.ok_or_else(|| Error::new("Missing workflow step"))?;
                self.visit(target, facts);
            }
            "back" => {
                self.go_back(facts);
            }
            "advance" => {
                advance_result = self.advance(facts);
            }
            "run_started" => {
                self.run_started();
            }
            "sources_emptied" => {
                self.sources_emptied(facts);
            }
            "direction_changed" => {
                self.direction_changed(facts);
            }
            "open_settings" => {
                self.open_settings(facts);
            }
            "open_review" => {
                self.open_review(facts);
            }
            _ => return Err(Error::new(format!("Unknown workflow action: {action}"))),
        }
        let decision = self.evaluate(facts);
        Ok(json!({
            "changed": *self != before,
            "step": self.step.code(),
            "furthest_step": self.furthest.code(),
            "advance_action": advance_result.map(WorkflowAdvanceAction::to_json),
            "workflow": decision.to_json(),
        }))
    }
}

/// Stateless helper: parse `step` / `furthest_step` / `facts` from a JSON request and evaluate.
pub fn handle_evaluate(req: &Value) -> Value {
    let step = req
        .get("step")
        .or_else(|| req.get("workspace_step"))
        .and_then(WorkflowStep::from_json)
        .unwrap_or(WorkflowStep::Direction);
    let furthest = req
        .get("furthest_step")
        .and_then(WorkflowStep::from_json)
        .unwrap_or(step);
    let state = WorkflowState::new(step, furthest);
    let facts_val = req.get("facts").unwrap_or(req);
    let facts = WorkflowFacts::from_json(facts_val);
    state.evaluate(&facts).to_json()
}

/// Stateless helper: parse `step` / `furthest_step` / `action` / `facts` and apply transition.
pub fn handle_transition(req: &Value) -> Result<Value> {
    let action = req["action"]
        .as_str()
        .ok_or_else(|| Error::new("Missing workflow action"))?;
    let step = req
        .get("step")
        .or_else(|| req.get("workspace_step"))
        .and_then(WorkflowStep::from_json)
        .unwrap_or(WorkflowStep::Direction);
    let furthest = req
        .get("furthest_step")
        .and_then(WorkflowStep::from_json)
        .unwrap_or(step);
    let target_step = req.get("target_step").and_then(WorkflowStep::from_json);
    let facts_val = req.get("facts").unwrap_or(req);
    let facts = WorkflowFacts::from_json(facts_val);
    let mut state = WorkflowState::new(step, furthest);
    state.apply_transition(action, target_step, &facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_facts() -> WorkflowFacts {
        WorkflowFacts {
            capabilities: PlatformCapabilities::macos(),
            target_confirmed: true,
            scan_complete: true,
            items_count: 3,
            scope_count: 3,
            ready_count: 2,
            unconverted_count: 1,
            ..WorkflowFacts::default()
        }
    }

    #[test]
    fn step_metadata_and_parsing() {
        assert_eq!(WorkflowStep::ALL.len(), 5);
        assert_eq!(WorkflowStep::Results.number(), 5);
        assert_eq!(WorkflowStep::from_number(0), None);
        assert_eq!(WorkflowStep::from_number(6), None);
        assert_eq!(
            WorkflowStep::from_code("import_photos"),
            Some(WorkflowStep::ImportPhotos)
        );
        assert_eq!(
            WorkflowStep::from_code("importPhotos"),
            Some(WorkflowStep::ImportPhotos)
        );
        assert_eq!(WorkflowStep::Direction.title(), "转换方向");
        assert_eq!(WorkflowStep::Results.title(), "执行结果");
    }

    #[test]
    fn unconfirmed_direction_blocks_all_later_steps() {
        let state = WorkflowState::default();
        let facts = WorkflowFacts::default();
        let dec = state.evaluate(&facts);
        assert_eq!(dec.visitable_steps, vec![WorkflowStep::Direction]);
        assert!(!dec.can_go_back);
        assert_eq!(dec.previous_step, None);
        assert!(!dec.can_advance);
        assert_eq!(dec.advance_action, None);
        assert!(!dec.primary_action.enabled);
        assert_eq!(dec.primary_action.title, "导入照片");
        assert_eq!(dec.primary_action_hint, "请选择左侧的方向卡片");
        assert!(!dec.can_shortcut_start);
    }

    #[test]
    fn confirmed_direction_empty_sources_and_scanning() {
        let mut state = WorkflowState::default();
        let mut facts = WorkflowFacts {
            target_confirmed: true,
            scan_complete: true,
            ..WorkflowFacts::default()
        };
        let dec = state.evaluate(&facts);
        assert!(dec.can_advance);
        assert_eq!(
            dec.advance_action,
            Some(WorkflowAdvanceAction::GoToStep(WorkflowStep::ImportPhotos))
        );
        assert_eq!(dec.primary_action_hint, "方向已选，下一步导入照片");

        assert_eq!(
            state.advance(&facts),
            Some(WorkflowAdvanceAction::GoToStep(WorkflowStep::ImportPhotos))
        );
        assert_eq!(state.step(), WorkflowStep::ImportPhotos);
        assert!(!state.can_advance(&facts));
        assert_eq!(state.primary_action_hint(&facts), "添加照片后选择本轮范围");

        // While scanning, primary action becomes Stop and hint says recognizing sources.
        facts.is_busy = true;
        facts.scan_complete = false;
        let scanning_dec = state.evaluate(&facts);
        assert!(scanning_dec.primary_action.is_stop);
        assert!(scanning_dec.primary_action.enabled);
        assert_eq!(scanning_dec.primary_action.title, "停止");
        assert_eq!(scanning_dec.primary_action_hint, "正在识别来源，请稍候");
        assert!(!scanning_dec.steps[2].can_visit);
    }

    #[test]
    fn explicit_empty_selection_blocks_conversion_and_preview() {
        let mut state = WorkflowState::default();
        state.set_step(WorkflowStep::ImportPhotos);
        let facts = WorkflowFacts {
            explicit_empty: true,
            ..ready_facts()
        };
        let dec = state.evaluate(&facts);
        assert!(!dec.can_advance);
        assert!(!dec.steps[2].can_visit);
        assert!(!dec.steps[3].can_visit);
        assert_eq!(dec.primary_action_hint, "已选 0 张，请重新勾选照片");
    }

    #[test]
    fn time_only_workspace_hint_on_conversion_step() {
        let mut state = WorkflowState::default();
        state.set_step(WorkflowStep::Conversion);
        let mut facts = ready_facts();
        assert_eq!(
            state.primary_action_hint(&facts),
            "只选择本轮处理特性，转换方向在第一步更改"
        );
        facts.is_time_only_workspace = true;
        assert_eq!(
            state.primary_action_hint(&facts),
            "仅补缺照片时间；原照片格式保持不变"
        );
    }

    #[test]
    fn preview_output_missing_then_unchanged_only_and_separate_folder() {
        let mut state = WorkflowState::default();
        state.set_step(WorkflowStep::Preview);
        let mut facts = ready_facts();
        let dec = state.evaluate(&facts);
        assert!(dec.can_advance);
        assert_eq!(
            dec.advance_action,
            Some(WorkflowAdvanceAction::ChooseOutput)
        );
        assert_eq!(dec.primary_action.title, "选择输出位置…");
        assert_eq!(dec.primary_action_hint, "请选择本轮输出位置");
        assert!(!dec.can_shortcut_start);

        // Choose output with ready items.
        facts.output_chosen = true;
        let dec2 = state.evaluate(&facts);
        assert!(dec2.can_advance);
        assert!(dec2.can_shortcut_start);
        assert_eq!(
            dec2.advance_action,
            Some(WorkflowAdvanceAction::ApproveAndStart)
        );
        assert_eq!(dec2.primary_action.title, "开始执行 2 张");
        assert_eq!(dec2.primary_action.count, Some(2));
        assert_eq!(
            dec2.primary_action_hint,
            "按本轮就绪范围执行，预估不代表实际成功"
        );

        // Separate unchanged export folder missing blocks approval.
        facts.unconverted_export_enabled = true;
        facts.unconverted_needs_folder = true;
        facts.unconverted_output_set = false;
        let dec3 = state.evaluate(&facts);
        assert!(!dec3.can_advance);
        assert_eq!(dec3.primary_action_hint, "请选择原样导出目录");

        // Zero ready items + unconverted export enabled with folder set => unchanged export only.
        facts.unconverted_output_set = true;
        facts.ready_count = 0;
        let dec4 = state.evaluate(&facts);
        assert!(dec4.can_advance);
        assert_eq!(dec4.primary_action.title, "原样导出 1 张");
        assert_eq!(dec4.primary_action.count, Some(1));

        // Zero ready + zero unconverted => blocked.
        facts.unconverted_count = 0;
        assert!(!state.can_advance(&facts));
    }

    #[test]
    fn frozen_execution_keeps_visited_steps_browsable_and_disables_stopping() {
        let mut state = WorkflowState::default();
        state.set_step(WorkflowStep::Preview);
        state.run_started();
        assert_eq!(state.step(), WorkflowStep::Results);
        assert_eq!(state.furthest(), WorkflowStep::Results);

        // Even if items/scope are empty during frozen execution, visited steps stay browsable.
        let running = WorkflowFacts {
            target_confirmed: true,
            is_busy: true,
            execution_active: true,
            ..WorkflowFacts::default()
        };
        assert!(state.can_visit(WorkflowStep::Conversion, &running));
        assert!(state.can_visit(WorkflowStep::Preview, &running));
        assert!(state.can_visit(WorkflowStep::Results, &running));
        let dec = state.evaluate(&running);
        assert!(dec.primary_action.is_stop);
        assert!(dec.primary_action.enabled);
        assert_eq!(dec.primary_action.title, "停止");
        assert_eq!(dec.primary_action_hint, "任务已冻结，可只读浏览前面的步骤");

        let stopping = WorkflowFacts {
            stopping: true,
            ..running
        };
        let dec_stop = state.evaluate(&stopping);
        assert!(dec_stop.primary_action.is_stop);
        assert!(!dec_stop.primary_action.enabled);
        assert_eq!(dec_stop.primary_action.title, "停止中");
        assert_eq!(dec_stop.primary_action_hint, "等待安全停止");
    }

    #[test]
    fn previous_step_skips_unreachable_steps() {
        let mut state = WorkflowState::default();
        state.set_step(WorkflowStep::Results);
        let facts = WorkflowFacts {
            explicit_empty: true,
            has_results: true,
            ..ready_facts()
        };
        assert_eq!(
            state.previous_step(&facts),
            Some(WorkflowStep::ImportPhotos)
        );
        assert!(state.go_back(&facts));
        assert_eq!(state.step(), WorkflowStep::ImportPhotos);
        assert!(state.go_back(&facts));
        assert_eq!(state.step(), WorkflowStep::Direction);
        assert!(!state.go_back(&facts));
    }

    #[test]
    fn direction_change_and_sources_emptied_recovery() {
        let mut state = WorkflowState::default();
        state.set_step(WorkflowStep::Preview);
        let facts = ready_facts();
        state.direction_changed(&facts);
        assert_eq!(state.step(), WorkflowStep::ImportPhotos);
        assert_eq!(state.furthest(), WorkflowStep::ImportPhotos);

        // While execution is active, neither direction_changed nor sources_emptied moves step.
        let mut running_state = WorkflowState::default();
        running_state.set_step(WorkflowStep::Results);
        let running_facts = WorkflowFacts {
            execution_active: true,
            is_busy: true,
            ..facts.clone()
        };
        running_state.direction_changed(&running_facts);
        running_state.sources_emptied(&running_facts);
        assert_eq!(running_state.step(), WorkflowStep::Results);

        // Sources emptied when idle falls back to ImportPhotos or Direction.
        state.set_step(WorkflowStep::Conversion);
        state.sources_emptied(&WorkflowFacts {
            target_confirmed: true,
            ..WorkflowFacts::default()
        });
        assert_eq!(state.step(), WorkflowStep::ImportPhotos);
        state.sources_emptied(&WorkflowFacts::default());
        assert_eq!(state.step(), WorkflowStep::Direction);
    }

    #[test]
    fn open_settings_and_open_review_and_json_transitions() {
        let mut state = WorkflowState::default();
        state.open_settings(&WorkflowFacts::default());
        assert_eq!(state.step(), WorkflowStep::Direction);

        state.open_settings(&WorkflowFacts {
            target_confirmed: true,
            ..WorkflowFacts::default()
        });
        assert_eq!(state.step(), WorkflowStep::ImportPhotos);

        state.open_settings(&ready_facts());
        assert_eq!(state.step(), WorkflowStep::Conversion);

        state.open_review(&ready_facts());
        assert_eq!(state.step(), WorkflowStep::Preview);

        let reply = handle_transition(&json!({
            "action": "advance",
            "step": "direction",
            "target_confirmed": true,
            "scan_complete": true,
        }))
        .unwrap();
        assert_eq!(reply["changed"], true);
        assert_eq!(reply["step"], "import_photos");
        assert_eq!(reply["advance_action"]["kind"], "go_to_step");
        assert_eq!(reply["advance_action"]["step"], "import_photos");
    }
}
