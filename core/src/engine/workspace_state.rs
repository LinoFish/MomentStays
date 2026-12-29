//! Platform-independent workspace state machine and orchestration rules
//! (migrated from `apple/macos/Sources/WorkspaceModel.swift`).
//!
//! Exposed to native hosts through `ms_workspace_call` (JSON in/out) and the
//! `workspace-state` request mode. Reuses existing shared decisions in
//! [`crate::engine::decisions`] (`queue`, `workspace`, `photo_time`, `settings`)
//! so one call computes the complete derived workspace plan (categories,
//! blocking reasons, burst group plans, time-repair candidacy, readiness,
//! scope/feature/search filtering, aggregate flags, and per-item preview
//! summaries) as well as pure state transitions (selection, burst choice,
//! settings/direction switch, start/launch preflight, review recovery,
//! delivery completion, and original-export report ingestion).

use crate::engine::decisions::{photo_time, queue, settings as core_settings, workspace};
use crate::engine::direction_catalog::PlatformCapabilities;
use crate::engine::workflow::{WorkflowFacts, WorkflowState, WorkflowStep};
use crate::{Error, Result};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

const BURST_APPLE_ONLY: &str = "连拍目前仅支持 Apple 目标";
const BURST_PARTIAL: &str = "只选择了部分成员；请选择全组，或显式按独立照片导出";
const BURST_NEEDS_REP: &str = "请选择代表帧";

const STATUS_PARTIAL_HONOR: &str = "部分可执行：HDR 不可转换";
const STATUS_MAY_FAIL: &str = "可能失败，需执行校验";
const STATUS_READY: &str = "预计可执行";
const STATUS_HAS_TIME: &str = "已有时间，无需补缺";
const STATUS_NEEDS_COVER: &str = "需确认封面";
const STATUS_ALREADY_CONVERTED: &str = "已有有效结果";
const STATUS_ORIGINAL_COPY: &str = "预计原样输出";
const STATUS_NOT_CONVERTED: &str = "本轮不转换";

const RES_ORIGINAL_COPY: &str = "预计按完整原资源输出；仍需检查必要资源是否可读。";
const RES_NO_OUTPUT: &str = "不生成转换成片；原因见本次计划。";
const RES_TIME_ONLY: &str = "预计输出：补缺时间的静态照片副本，保持原格式";
const RES_MOTION: &str = "预计输出：目标动态格式与必要配对资源";
const RES_BURST: &str = "预计输出：所选连拍成员与组资源";
const RES_STATIC_HDR: &str = "预计输出：静态 HDR 单图，不生成实况视频";

const TIME_ORIGIN_UNIX: &str = "Unix 时间";
const TIME_ORIGIN_FILENAME: &str = "文件名候选，待核对";
const TIME_SYNTHETIC: &str = "按冻结基准与原文件名顺序生成合成时间，非真实拍摄时间。";
const TIME_NONE: &str = "没有可靠时间，保留原元数据，不计为补缺成功。";

const PLAN_COPIED: &str = "照片已按原资源输出，未计为转换。已有已校验结果，本轮不重复处理。";
const PLAN_ALREADY_CONVERTED: &str = "已有已校验结果；不作为本次新转换";
const PLAN_LIBRARY_STATIC: &str =
    "系统照片图库中的静态图片当前不转换或原样导出；可先将原件保存到文件，再添加该文件。";
const PLAN_BURST_INDEPENDENT: &str = "原样输出所选独立照片，不写连拍标记";
const PLAN_BURST_GROUP: &str = "连拍标记转换 · 保留现有原序号与全部所选帧；允许缺帧，不猜原总数";
const PLAN_MANUAL: &str = "需人工确认动态封面；未确认可在本轮跳过，原静态图不变";
const PLAN_TIME_REPAIR: &str = "PhotoTime：只补全输出副本的缺失拍摄时间，保留原编码与其他特性；没有可靠日期且未选合成排序时间时不写拍摄时间。";
const PLAN_TIME_UNSUPPORTED_MOTION: &str =
    "时间写入尚不支持当前目标动态容器的安全重封装；请关闭补缺选项或更改路线，不会静默拆为静态图。";
const PLAN_UNCONVERTIBLE_DEFAULT: &str = "当前不能转换；可选择原样导出，不承诺目标兼容";
const PLAN_STATIC_HDR: &str = "静态 HDR：独立单图处理；没有视频、封面或实况配对";
const PLAN_LIVE_TO_APPLE: &str = "实况转换为 Apple 配对资源";
const PLAN_LIVE_TO_OTHER: &str = "实况转换为目标动态格式";
const PLAN_LIVE_KEEP: &str = "保留动态、声音与可信封面";
const PLAN_HONOR_EHDR_ON: &str = "荣耀 EHDR（实验性）已启用：将按双轨道无损转为标准 Ultra HDR";
const PLAN_HONOR_EHDR_OFF: &str =
    "荣耀 EHDR（实验性）未启用：仅执行实况封装，原样保留私有 EHDR 扩展";
const PLAN_HONOR_UNVERIFIED: &str =
    "荣耀私有 HDR 不在已标定配置内：原样保留私有扩展，不阻断实况转换";
const PLAN_HDR_EXPERIMENT_ON: &str =
    "HDR 按实际能力处理；旧版及实验性私有 HDR 转换已启用，无法处理时记录忽略原因，不阻断其他已支持步骤";
const PLAN_HDR_STANDARD: &str =
    "HDR 按标准兼容路径处理；其他旧版及实验性私有 HDR 转换未启用或不适用于当前输出";
const PLAN_CUSTOM_COVER_NO_HDR: &str = "自选高清封面为 JPEG，不保留原封面的 HDR";

const NOTICE_SOURCES_CHANGED: &str = "所选来源发生变化，请重新扫描并确认选择";
const NOTICE_NO_CONVERTIBLE_SELECTED: &str =
    "没有已选择且可转换的照片；未确认的手动项目保留在队列中";
const NOTICE_SOURCES_ALREADY_PRESENT: &str = "这些来源已在列表中";
const NOTICE_UNSTARTED_ERROR: &str = "执行未开始，请检查后重试";
const NOTICE_REVIEW_CHANGED: &str = "本轮来源发生变化，请重新检查迁移计划";
const NOTICE_MANUAL_FRAME_CHANGED: &str = "来源发生变化，请重新扫描并选帧";

const DELIVERY_STOPPED: &str = "任务已停止，已完成结果保留";
const DELIVERY_PARTIAL: &str = "已完成，部分文件需要检查";
const DELIVERY_COMPLETE: &str = "转换及交付处理完成";

const HONOR_HDR_LABEL: &str = "荣耀私有 HDR";

const SCOPES: [&str; 6] = ["ready", "manual", "completed", "all", "still", "attention"];

/// Dispatch one workspace state-machine request.
pub fn handle_request(req: &Value) -> Result<Value> {
    let op = req["op"]
        .as_str()
        .ok_or_else(|| Error::new("Missing workspace op"))?;
    match op {
        "plan" => compute_plan(req),
        "burst-info" => compute_burst_info(req),
        "burst-choice-update" => burst_choice_update(req),
        "burst-choices-prune" => burst_choices_prune(req),
        "selection-transition" => selection_transition(req),
        "settings-transition" => settings_transition(req),
        "start-preflight" => start_preflight(req),
        "launch-validate" => launch_validate(req),
        "recover-review" => recover_review(req),
        "finish-delivery" => finish_delivery(req),
        "record-original-export" => record_original_export(req),
        "append-sources" => append_sources_plan(req),
        "direction-catalog" => Ok(crate::engine::direction_catalog::catalog_json(req)),
        "output-availability" => Ok(crate::engine::direction_catalog::output_availability_json(
            req,
        )),
        "import-scope-description" => {
            let caps = req
                .get("capabilities")
                .map(PlatformCapabilities::from_json)
                .unwrap_or_else(PlatformCapabilities::macos);
            Ok(json!({
                "description": import_scope_description(
                    req["direction"].as_str().unwrap_or("to-apple"),
                    caps,
                )
            }))
        }
        "workflow" => Ok(crate::engine::workflow::handle_evaluate(req)),
        "workflow-transition" => crate::engine::workflow::handle_transition(req),
        _ => Err(Error::new(format!("Unknown workspace op: {op}"))),
    }
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn category_scope(category: &str) -> Option<&'static str> {
    match category {
        "manual" => Some("manual"),
        "ready" => Some("ready"),
        "static" => Some("still"),
        "converted" => Some("completed"),
        "inspect" => Some("attention"),
        _ => None,
    }
}

fn format_local_datetime(reference: f64, zone: &dyn photo_time::Zone) -> String {
    let offset = zone.offset(reference);
    let local_secs = (reference.floor() as i64) + photo_time::REFERENCE_1970 + offset;
    let days = local_secs.div_euclid(86_400);
    let sod = local_secs.rem_euclid(86_400);
    let h = sod / 3600;
    let m = (sod % 3600) / 60;
    let s = sod % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mo <= 2 { y + 1 } else { y };
    format!("{yr:04}:{mo:02}:{d:02} {h:02}:{m:02}:{s:02}")
}

fn resolve_zone(
    host: &dyn photo_time::Host,
    requested: Option<&str>,
    default_id: &str,
) -> (String, Box<dyn photo_time::Zone>) {
    if let Some(id) = requested.filter(|s| !s.is_empty()) {
        if let Some(z) = host.zone(id) {
            return (id.to_string(), z);
        }
    }
    if !default_id.is_empty() {
        if let Some(z) = host.zone(default_id) {
            return (default_id.to_string(), z);
        }
    }
    ("UTC".to_string(), Box::new(photo_time::Fixed(0)))
}

struct BurstGroupInput {
    id: String,
    signature: String,
    representative: Option<String>,
    supported: bool,
    ordered: bool,
    reason: String,
    members: Vec<String>,
}

impl BurstGroupInput {
    fn from_json(v: &Value) -> Self {
        let members = v["members"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m["source"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        BurstGroupInput {
            id: v["id"].as_str().unwrap_or("").to_string(),
            signature: v["signature"].as_str().unwrap_or("").to_string(),
            representative: v["representative"].as_str().map(String::from),
            supported: v["supported"].as_bool().unwrap_or(false),
            ordered: v["ordered"].as_bool().unwrap_or(false),
            reason: v["reason"].as_str().unwrap_or("").to_string(),
            members,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BurstChoiceState {
    signature: String,
    representative: Option<String>,
    independent: bool,
}

impl BurstChoiceState {
    fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        Some(BurstChoiceState {
            signature: obj.get("signature")?.as_str()?.to_string(),
            representative: obj
                .get("representative")
                .and_then(Value::as_str)
                .map(String::from),
            independent: obj
                .get("independent")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }
    fn json(&self) -> Value {
        json!({
            "signature": self.signature,
            "representative": self.representative,
            "independent": self.independent,
        })
    }
}

fn effective_burst_choice(
    group: &BurstGroupInput,
    choices: &HashMap<String, BurstChoiceState>,
) -> BurstChoiceState {
    if let Some(c) = choices.get(&group.id) {
        if c.signature == group.signature {
            return c.clone();
        }
    }
    BurstChoiceState {
        signature: group.signature.clone(),
        representative: group.representative.clone(),
        independent: false,
    }
}

fn burst_selected_count(
    group: &BurstGroupInput,
    has_explicit_selection: bool,
    selected_ids: &HashSet<String>,
) -> usize {
    group
        .members
        .iter()
        .filter(|m| !has_explicit_selection || selected_ids.contains(*m))
        .count()
}

fn burst_blocking_reason(
    group: &BurstGroupInput,
    choice: &BurstChoiceState,
    selected_count: usize,
    direction: &str,
) -> Option<String> {
    if selected_count == 0 {
        return None;
    }
    if direction != "to-apple" {
        return Some(BURST_APPLE_ONLY.into());
    }
    if !group.supported {
        return Some(group.reason.clone());
    }
    if choice.independent {
        return None;
    }
    if selected_count != group.members.len() {
        return Some(BURST_PARTIAL.into());
    }
    if !group.ordered {
        return Some(group.reason.clone());
    }
    if selected_count > 1
        && !choice
            .representative
            .as_deref()
            .is_some_and(|rep| group.members.iter().any(|m| m == rep))
    {
        return Some(BURST_NEEDS_REP.into());
    }
    None
}

fn parse_burst_choices(v: &Value) -> HashMap<String, BurstChoiceState> {
    let mut out = HashMap::new();
    if let Some(map) = v.as_object() {
        for (k, val) in map {
            if let Some(c) = BurstChoiceState::from_json(val) {
                out.insert(k.clone(), c);
            }
        }
    }
    out
}

fn parse_string_set(v: &Value) -> HashSet<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

struct PlanItemInput {
    id: String,
    name: String,
    relative: String,
    manufacturer: String,
    detail: String,
    hdr: String,
    is_motion: bool,
    confirmed_static: bool,
    has_burst: bool,
    burst_supported: Option<bool>,
    burst_reason: String,
    capture_time_missing: Option<bool>,
    private_hdr_supported: Option<bool>,
    custom_cover: bool,
    has_origin: bool,
    original_stem: String,
    queue_item: queue::Item,
    workspace_item: workspace::Item,
}

impl PlanItemInput {
    fn from_json(v: &Value) -> Self {
        let queue_item = queue::Item::from_json(v);
        let workspace_item = workspace::Item::from_json(v);
        let has_burst = v["burst"].is_object() || v["has_burst"].as_bool() == Some(true);
        let burst_reason = v["burst"]["reason"]
            .as_str()
            .or_else(|| v["burst_reason"].as_str())
            .unwrap_or("")
            .to_string();
        let name = v["name"].as_str().unwrap_or("").to_string();
        let original_stem = v["original_stem"].as_str().unwrap_or("").to_string();
        PlanItemInput {
            id: v["id"].as_str().unwrap_or("").to_string(),
            name,
            relative: v["relative"].as_str().unwrap_or("").to_string(),
            manufacturer: v["manufacturer"].as_str().unwrap_or("").to_string(),
            detail: v["detail"].as_str().unwrap_or("").to_string(),
            hdr: v["hdr"].as_str().unwrap_or("").to_string(),
            is_motion: queue_item.is_motion,
            confirmed_static: queue_item.confirmed_static,
            has_burst,
            burst_supported: queue_item.burst_supported,
            burst_reason,
            capture_time_missing: v["capture_time_missing"].as_bool(),
            private_hdr_supported: v["private_hdr_supported"].as_bool(),
            custom_cover: queue_item.custom_cover,
            has_origin: v["has_origin"].as_bool().unwrap_or(false),
            original_stem,
            queue_item,
            workspace_item,
        }
    }
}

fn feature_matches(feature: &str, item: &PlanItemInput) -> bool {
    match feature {
        "live" => item.is_motion,
        "hdr" => contains_ci(&item.hdr, "HDR"),
        "burst" => item.has_burst,
        "missingTime" => item.capture_time_missing == Some(true),
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ComputedItem {
    id: String,
    static_hdr: bool,
    convertible: bool,
    initial_state: &'static str,
    category: &'static str,
    display_state: &'static str,
    blocking_reason: Option<String>,
    is_time_repair_candidate: bool,
    is_migration_ready: bool,
    preview_risk: bool,
    anticipated_status: String,
    expected_resources: &'static str,
    anticipated_time: Option<String>,
    plan_summary: String,
}

impl ComputedItem {
    fn to_json(&self, index: Option<usize>) -> Value {
        let mut obj = Map::with_capacity(15);
        if let Some(idx) = index {
            obj.insert("index".to_string(), json!(idx));
        }
        obj.insert("id".to_string(), json!(self.id));
        obj.insert("static_hdr".to_string(), json!(self.static_hdr));
        obj.insert("convertible".to_string(), json!(self.convertible));
        obj.insert("initial_state".to_string(), json!(self.initial_state));
        obj.insert("category".to_string(), json!(self.category));
        obj.insert("display_state".to_string(), json!(self.display_state));
        obj.insert("blocking_reason".to_string(), json!(self.blocking_reason));
        obj.insert(
            "is_time_repair_candidate".to_string(),
            json!(self.is_time_repair_candidate),
        );
        obj.insert(
            "is_migration_ready".to_string(),
            json!(self.is_migration_ready),
        );
        obj.insert("preview_risk".to_string(), json!(self.preview_risk));
        obj.insert(
            "anticipated_status".to_string(),
            json!(self.anticipated_status),
        );
        obj.insert(
            "expected_resources".to_string(),
            json!(self.expected_resources),
        );
        obj.insert("anticipated_time".to_string(), json!(self.anticipated_time));
        obj.insert("plan_summary".to_string(), json!(self.plan_summary));
        Value::Object(obj)
    }
}

struct WorkspaceSessionInner {
    items: Vec<PlanItemInput>,
    burst_groups: Vec<BurstGroupInput>,
    burst_membership: HashMap<String, usize>,
    search_haystacks: Vec<String>,
    last_items: Vec<ComputedItem>,
    // The unfiltered reply and its request key. Selection, item and workflow
    // mutations invalidate it, so filtering can reuse the entire item plan.
    plan_cache: Option<(Value, Value)>,
    selected_ids: HashSet<String>,
    explicit_selection: bool,
    items_generation: u64,
    workflow: WorkflowState,
}

/// Stateful workspace session holding the scanned item table, burst groups,
/// and 5-step workflow cursor across interactive UI updates (selection toggles,
/// search keystrokes, scope switches, settings changes, step navigation) so
/// callers only send lightweight dynamic state.
pub struct WorkspaceSession {
    inner: Mutex<WorkspaceSessionInner>,
}

impl Default for WorkspaceSession {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceSession {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(WorkspaceSessionInner {
                items: Vec::new(),
                burst_groups: Vec::new(),
                burst_membership: HashMap::new(),
                search_haystacks: Vec::new(),
                last_items: Vec::new(),
                plan_cache: None,
                selected_ids: HashSet::new(),
                explicit_selection: false,
                items_generation: 0,
                workflow: WorkflowState::default(),
            }),
        }
    }

    pub fn handle_request(&self, req: &Value) -> Result<Value> {
        let op = req["op"]
            .as_str()
            .ok_or_else(|| Error::new("Missing workspace op"))?;
        match op {
            "sync_items" => {
                let items_json = req["items"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                let items: Vec<PlanItemInput> =
                    items_json.iter().map(PlanItemInput::from_json).collect();
                let search_haystacks: Vec<String> = items
                    .iter()
                    .map(|item| {
                        format!("{} {} {}", item.name, item.relative, item.manufacturer)
                            .to_lowercase()
                    })
                    .collect();
                let burst_groups: Vec<BurstGroupInput> = req["burst_groups"]
                    .as_array()
                    .map(|a| a.iter().map(BurstGroupInput::from_json).collect())
                    .unwrap_or_default();
                let mut burst_membership: HashMap<String, usize> = HashMap::new();
                for (g_idx, g) in burst_groups.iter().enumerate() {
                    for member in &g.members {
                        burst_membership.entry(member.clone()).or_insert(g_idx);
                    }
                }
                let items_count = items.len();
                let burst_groups_count = burst_groups.len();
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                inner.items = items;
                inner.burst_groups = burst_groups;
                inner.burst_membership = burst_membership;
                inner.search_haystacks = search_haystacks;
                inner.last_items.clear();
                inner.plan_cache = None;
                inner.items_generation = inner.items_generation.wrapping_add(1);
                let generation = inner.items_generation;
                Ok(json!({
                    "ok": true,
                    "items_count": items_count,
                    "burst_groups_count": burst_groups_count,
                    "generation": generation,
                }))
            }
            "append_items" => {
                let items_json = req["items"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                let new_items: Vec<PlanItemInput> =
                    items_json.iter().map(PlanItemInput::from_json).collect();
                let new_haystacks: Vec<String> = new_items
                    .iter()
                    .map(|item| {
                        format!("{} {} {}", item.name, item.relative, item.manufacturer)
                            .to_lowercase()
                    })
                    .collect();
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                inner.items.extend(new_items);
                inner.search_haystacks.extend(new_haystacks);
                inner.last_items.clear();
                inner.plan_cache = None;
                inner.items_generation = inner.items_generation.wrapping_add(1);
                let items_count = inner.items.len();
                let generation = inner.items_generation;
                Ok(json!({
                    "ok": true,
                    "items_count": items_count,
                    "generation": generation,
                }))
            }
            "update_item_results" => {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let mut updated = 0usize;
                if req["reset"].as_bool() == Some(true) {
                    if let Some(indices) = req["indices"].as_array() {
                        for idx_val in indices {
                            if let Some(idx) = idx_val.as_u64().map(|n| n as usize) {
                                if let Some(item) = inner.items.get_mut(idx) {
                                    item.queue_item.result_state = None;
                                    updated += 1;
                                }
                            }
                        }
                    } else {
                        for item in &mut inner.items {
                            item.queue_item.result_state = None;
                            updated += 1;
                        }
                    }
                }
                if let Some(updates) = req["updates"].as_array() {
                    for u in updates {
                        let Some(idx) = u["index"].as_u64().map(|n| n as usize) else {
                            continue;
                        };
                        let Some(item) = inner.items.get_mut(idx) else {
                            continue;
                        };
                        item.queue_item.result_state = u
                            .get("result_state")
                            .and_then(Value::as_str)
                            .and_then(queue::State::from_code);
                        if let Some(detail) = u.get("detail").and_then(Value::as_str) {
                            if !detail.is_empty() {
                                item.detail = detail.to_string();
                            }
                        }
                        updated += 1;
                    }
                }
                if updated > 0 {
                    inner.plan_cache = None;
                }
                Ok(json!({
                    "ok": true,
                    "updated": updated,
                }))
            }
            "selection-transition" => {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                // Explicit snapshots keep the original stateless contract.
                if req.get("selected_ids").is_some() || req.get("has_explicit_selection").is_some()
                {
                    return selection_transition(req);
                }
                let inner = &mut *inner;
                let before = inner.explicit_selection;
                let (added, removed) =
                    apply_selection(req, &mut inner.selected_ids, &mut inner.explicit_selection)?;
                if before != inner.explicit_selection || !added.is_empty() || !removed.is_empty() {
                    inner.plan_cache = None;
                }
                Ok(json!({
                    "has_explicit_selection": inner.explicit_selection,
                    "added_ids": added,
                    "removed_ids": removed,
                }))
            }
            "plan" => {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let mut key = req.clone();
                if let Some(fields) = key.as_object_mut() {
                    for field in [
                        "search",
                        "feature_filters",
                        "source_filter",
                        "queue_scope",
                        "diff_items",
                    ] {
                        fields.remove(field);
                    }
                }
                let inner = &mut *inner;
                let legacy_selection = (req.get("selected_ids").is_some()
                    || req.get("has_explicit_selection").is_some())
                .then(|| parse_string_set(&req["selected_ids"]));
                let (selected, explicit) = if let Some(ids) = &legacy_selection {
                    (
                        ids,
                        req["has_explicit_selection"].as_bool().unwrap_or(false),
                    )
                } else {
                    (&inner.selected_ids, inner.explicit_selection)
                };
                let diff = req["diff_items"].as_bool() == Some(true)
                    && inner.last_items.len() == inner.items.len();
                let mut reply;
                if let Some((_, cached)) = inner.plan_cache.as_ref().filter(|(k, _)| *k == key) {
                    reply = cached.clone();
                    encode_plan_items(
                        &mut reply,
                        &inner.last_items,
                        diff.then_some(&inner.last_items),
                    );
                } else {
                    let (base, computed) = compute_plan_core(
                        &inner.items,
                        &inner.burst_groups,
                        &inner.burst_membership,
                        req,
                        selected,
                        explicit,
                        &mut inner.workflow,
                    );
                    reply = base.clone();
                    encode_plan_items(&mut reply, &computed, diff.then_some(&inner.last_items));
                    inner.last_items = computed;
                    inner.plan_cache = Some((key, base));
                }
                apply_plan_filters(
                    &mut reply,
                    &inner.items,
                    &inner.last_items,
                    Some(&inner.search_haystacks),
                    selected,
                    req,
                );
                Ok(reply)
            }
            "workflow" => {
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                let before = inner.workflow;
                sync_workflow_from_req(&mut inner.workflow, req);
                if inner.workflow != before {
                    inner.plan_cache = None;
                }
                let facts_val = req.get("facts").unwrap_or(req);
                let mut facts = WorkflowFacts::from_json(facts_val);
                if facts_val.get("items_count").is_none() {
                    facts.items_count = inner.items.len();
                }
                Ok(inner.workflow.evaluate(&facts).to_json())
            }
            "workflow-transition" => {
                let action = req["action"]
                    .as_str()
                    .ok_or_else(|| Error::new("Missing workflow action"))?;
                let target_step = req.get("target_step").and_then(WorkflowStep::from_json);
                let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                inner.plan_cache = None;
                sync_workflow_from_req(&mut inner.workflow, req);
                let facts_val = req.get("facts").unwrap_or(req);
                let mut facts = WorkflowFacts::from_json(facts_val);
                if facts_val.get("items_count").is_none() {
                    facts.items_count = inner.items.len();
                }
                inner.workflow.apply_transition(action, target_step, &facts)
            }
            _ => handle_request(req),
        }
    }
}

fn sync_workflow_from_req(workflow: &mut WorkflowState, req: &Value) {
    let step = req
        .get("step")
        .or_else(|| req.get("workspace_step"))
        .and_then(WorkflowStep::from_json);
    let furthest = req.get("furthest_step").and_then(WorkflowStep::from_json);
    match (step, furthest) {
        (Some(s), Some(f)) => workflow.sync(s, f),
        (Some(s), None) => workflow.set_step(s),
        (None, Some(f)) => workflow.sync(workflow.step(), f),
        (None, None) => {}
    }
}

fn compute_plan(req: &Value) -> Result<Value> {
    let items_json = req["items"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let items: Vec<PlanItemInput> = items_json.iter().map(PlanItemInput::from_json).collect();
    let burst_groups: Vec<BurstGroupInput> = req["burst_groups"]
        .as_array()
        .map(|a| a.iter().map(BurstGroupInput::from_json).collect())
        .unwrap_or_default();
    let mut burst_membership: HashMap<String, usize> = HashMap::new();
    for (g_idx, g) in burst_groups.iter().enumerate() {
        for member in &g.members {
            burst_membership.entry(member.clone()).or_insert(g_idx);
        }
    }
    let mut workflow = WorkflowState::default();
    let selected_ids = parse_string_set(&req["selected_ids"]);
    let (mut reply, computed) = compute_plan_core(
        &items,
        &burst_groups,
        &burst_membership,
        req,
        &selected_ids,
        req["has_explicit_selection"].as_bool().unwrap_or(false),
        &mut workflow,
    );
    apply_plan_filters(&mut reply, &items, &computed, None, &selected_ids, req);
    encode_plan_items(&mut reply, &computed, None);
    Ok(reply)
}

fn compute_plan_core(
    items: &[PlanItemInput],
    burst_groups: &[BurstGroupInput],
    burst_membership: &HashMap<String, usize>,
    req: &Value,
    selected_ids: &HashSet<String>,
    has_explicit_selection: bool,
    workflow: &mut WorkflowState,
) -> (Value, Vec<ComputedItem>) {
    let s = &req["settings"];
    let queue_settings = queue::Settings::from_json(s);
    let direction = s["direction"].as_str().unwrap_or("to-apple");
    let destination = s["destination"].as_str().unwrap_or("ask");
    let export_mode = s["export_mode"].as_str().unwrap_or("livephoto");
    let legacy_hdr = s["legacy_hdr"].as_bool().unwrap_or(false);
    let honor_ehdr_enabled = s["honor_ehdr_enabled"].as_bool().unwrap_or(false);
    let private_hdr_experiment_available = s["private_hdr_experiment_available"]
        .as_bool()
        .unwrap_or(false);
    let private_hdr_experiment_enabled = s["private_hdr_experiment_enabled"]
        .as_bool()
        .unwrap_or(false);
    let live_conversion = s["live_conversion"].as_bool();
    let photo_time_repair = s["photo_time_repair"].as_bool() == Some(true);
    let photo_time_synthetic = s["photo_time_synthetic"].as_bool() == Some(true);
    let photo_time_zone = s["photo_time_zone"].as_str();
    let default_time_zone = req["default_time_zone"].as_str().unwrap_or("UTC");

    let unconverted_export = req["unconverted_export"].as_str().unwrap_or("none");
    let unconverted_output_set = req["unconverted_output_set"].as_bool().unwrap_or(false);
    let migration_target_confirmed = req["migration_target_confirmed"].as_bool().unwrap_or(false);
    let scan_complete = req["scan_complete"].as_bool().unwrap_or(false);
    let is_busy = req["is_busy"].as_bool().unwrap_or(false);
    let sharing = req["sharing"].as_bool().unwrap_or(false);
    let output_is_chosen = req["output_is_chosen"].as_bool().unwrap_or(false);
    let manual_plan_active = req["manual_plan_active"].as_bool().unwrap_or(false);
    let manual_preparation = req["manual_preparation"].as_bool().unwrap_or(false);
    let manual_prompt_presented = req["manual_prompt_presented"].as_bool().unwrap_or(false);

    let override_flags = req.get("manual_cover_ids").is_some()
        || req.get("custom_cover_ids").is_some()
        || req.get("manual_midpoint_ids").is_some();
    let manual_cover_ids: HashSet<&str> = req["manual_cover_ids"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let custom_cover_ids: HashSet<&str> = req["custom_cover_ids"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let manual_midpoint_ids: HashSet<&str> = req["manual_midpoint_ids"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let any_flag_override = override_flags
        && (!manual_cover_ids.is_empty()
            || !custom_cover_ids.is_empty()
            || !manual_midpoint_ids.is_empty());

    // 1. Queue state decisions for every item.
    let queue_decisions: Vec<queue::Decision> = items
        .iter()
        .map(|i| {
            if any_flag_override {
                let id = i.id.as_str();
                let mc = manual_cover_ids.contains(id);
                let cc = custom_cover_ids.contains(id);
                let mm = manual_midpoint_ids.contains(id);
                if mc != i.queue_item.manual_cover
                    || cc != i.queue_item.custom_cover
                    || mm != i.queue_item.manual_midpoint
                {
                    let mut q = i.queue_item.clone();
                    q.manual_cover = mc;
                    q.custom_cover = cc;
                    q.manual_midpoint = mm;
                    return queue::decide(&q, &queue_settings);
                }
            }
            queue::decide(&i.queue_item, &queue_settings)
        })
        .collect();

    // 2. Display state for every item.
    let display_states: Vec<queue::State> = items
        .iter()
        .zip(&queue_decisions)
        .map(|(item, dec)| {
            let effective_state = item.queue_item.result_state.unwrap_or(dec.initial_state);
            if dec.category == queue::State::Converted && effective_state == queue::State::Copied {
                queue::State::Copied
            } else {
                dec.category
            }
        })
        .collect();

    // 3. Migration scope indices.
    let migration_scope_indices: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(idx, item)| {
            if has_explicit_selection {
                selected_ids.contains(&item.id)
            } else {
                queue_decisions[*idx].category != queue::State::Converted
            }
        })
        .map(|(idx, _)| idx)
        .collect();

    // 4. availableLive.
    let available_live = migration_scope_indices
        .iter()
        .any(|&idx| items[idx].is_motion && !items[idx].has_burst);

    // 5. Blocking reasons using shared `decisions::workspace::blocking_reason`.
    let mut ws_settings = workspace::Settings::from_json(s);
    ws_settings.available_live = available_live;
    let blocking_reasons: Vec<Option<String>> = items
        .iter()
        .map(|item| {
            if override_flags && !custom_cover_ids.is_empty() {
                let cc = custom_cover_ids.contains(item.id.as_str());
                if cc != item.workspace_item.custom_cover {
                    let mut wi = item.workspace_item.clone();
                    wi.custom_cover = cc;
                    return workspace::blocking_reason(&wi, &ws_settings);
                }
            }
            workspace::blocking_reason(&item.workspace_item, &ws_settings)
        })
        .collect();

    // 6. Burst groups, choices, and blocking reasons.
    let burst_choices = parse_burst_choices(&req["burst_choices"]);
    struct BurstComputed {
        selected_count: usize,
        choice: BurstChoiceState,
        blocking_reason: Option<String>,
        is_selected: bool,
    }
    let burst_computed: Vec<BurstComputed> = burst_groups
        .iter()
        .map(|g| {
            let choice = effective_burst_choice(g, &burst_choices);
            let selected_count = burst_selected_count(g, has_explicit_selection, selected_ids);
            let reason = burst_blocking_reason(g, &choice, selected_count, direction);
            let is_selected = selected_count > 0 && g.supported;
            BurstComputed {
                selected_count,
                choice,
                blocking_reason: reason,
                is_selected,
            }
        })
        .collect();

    // 7. Time zone + inferred filename times (only when photo_time_repair is on).
    let (zone_id, zone) = if photo_time_repair {
        resolve_zone(photo_time::system(), photo_time_zone, default_time_zone)
    } else {
        (
            "UTC".to_string(),
            Box::new(photo_time::Fixed(0)) as Box<dyn photo_time::Zone>,
        )
    };
    let mut inferred_cache: HashMap<&str, Option<(f64, photo_time::TimeSource)>> = HashMap::new();
    let mut item_inferred: Vec<Option<(f64, photo_time::TimeSource)>> =
        Vec::with_capacity(items.len());
    for item in items {
        if photo_time_repair && item.capture_time_missing == Some(true) {
            let val = *inferred_cache
                .entry(item.original_stem.as_str())
                .or_insert_with(|| photo_time::inferred(&item.original_stem, zone.as_ref()));
            item_inferred.push(val);
        } else {
            item_inferred.push(None);
        }
    }

    // 8. Time-repair candidacy.
    let time_mode_allowed =
        live_conversion == Some(false) || !available_live || export_mode != "auxiliary-only";
    let time_repair_candidates: Vec<bool> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            !item.has_origin
                && photo_time_repair
                && time_mode_allowed
                && item.confirmed_static
                && !item.has_burst
                && item.capture_time_missing == Some(true)
                && !item.is_motion
                && (photo_time_synthetic || item_inferred[idx].is_some())
        })
        .collect();

    // 9. isMigrationReady.
    let migration_ready: Vec<bool> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            if blocking_reasons[idx].is_some() {
                return false;
            }
            if photo_time_repair
                && direction != "to-apple"
                && item.is_motion
                && item.capture_time_missing == Some(true)
            {
                return false;
            }
            let eligible = time_repair_candidates[idx]
                || (queue_decisions[idx].convertible
                    && queue_decisions[idx].category == queue::State::Ready);
            if !eligible {
                return false;
            }
            if let Some(&g_idx) = burst_membership.get(item.id.as_str()) {
                return burst_computed[g_idx].blocking_reason.is_none();
            }
            true
        })
        .collect();

    // 10. Ready / unconverted / manual / conversion subsets.
    let migration_ready_indices: Vec<usize> = migration_scope_indices
        .iter()
        .copied()
        .filter(|&idx| migration_ready[idx])
        .collect();
    let migration_unconverted_indices: Vec<usize> = migration_scope_indices
        .iter()
        .copied()
        .filter(|&idx| {
            !migration_ready[idx] && queue_decisions[idx].category != queue::State::Converted
        })
        .collect();
    let manual_item_indices: Vec<usize> = queue_decisions
        .iter()
        .enumerate()
        .filter(|(_, d)| d.category == queue::State::Manual)
        .map(|(idx, _)| idx)
        .collect();
    let conversion_item_indices: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(idx, item)| {
            let cat = queue_decisions[*idx].category;
            blocking_reasons[*idx].is_none()
                && queue_decisions[*idx].convertible
                && (!item.has_burst || direction == "to-apple")
                && cat != queue::State::Manual
                && if has_explicit_selection {
                    selected_ids.contains(&item.id)
                } else {
                    cat == queue::State::Ready || cat == queue::State::Converted
                }
        })
        .map(|(idx, _)| idx)
        .collect();

    // 11. Aggregate flags & counts.
    let is_time_only_workspace = photo_time_repair
        && direction == "to-apple"
        && time_mode_allowed
        && !migration_scope_indices.is_empty()
        && migration_scope_indices.iter().all(|&idx| {
            let item = &items[idx];
            !item.has_origin
                && item.confirmed_static
                && !queue_decisions[idx].static_hdr
                && !item.is_motion
                && !item.has_burst
        });
    let motion_count = queue_decisions.iter().filter(|d| d.convertible).count();
    let issue_count = queue_decisions
        .iter()
        .filter(|d| d.category == queue::State::Inspect)
        .count();
    let available_burst = direction == "to-apple"
        && migration_scope_indices
            .iter()
            .any(|&idx| items[idx].burst_supported == Some(true));
    let available_honor_ehdr = private_hdr_experiment_available
        && migration_scope_indices.iter().any(|&idx| {
            queue_decisions[idx].convertible
                && items[idx].hdr == HONOR_HDR_LABEL
                && items[idx].private_hdr_supported == Some(true)
        });
    let available_hdr = private_hdr_experiment_available
        && migration_scope_indices.iter().any(|&idx| {
            queue_decisions[idx].convertible
                && (queue_decisions[idx].static_hdr || items[idx].hdr.contains("HDR"))
                && items[idx].hdr != HONOR_HDR_LABEL
        });
    let available_time = migration_scope_indices.iter().any(|&idx| {
        let item = &items[idx];
        (item.confirmed_static
            && !queue_decisions[idx].static_hdr
            && !item.is_motion
            && !item.has_burst)
            || migration_ready[idx]
    });
    let available_metadata_time = direction == "to-apple"
        || migration_scope_indices
            .iter()
            .any(|&idx| !items[idx].is_motion && !items[idx].has_burst);

    let can_review_migration = migration_target_confirmed
        && scan_complete
        && !is_busy
        && !sharing
        && (!has_explicit_selection || !selected_ids.is_empty())
        && !items.is_empty();
    let unconverted_needs_folder =
        super::delivery::original_route(destination, unconverted_export).needs_folder;
    let can_approve_migration = can_review_migration
        && output_is_chosen
        && (!unconverted_needs_folder || unconverted_output_set)
        && (!migration_ready_indices.is_empty()
            || (unconverted_export != "none" && !migration_unconverted_indices.is_empty()));
    let can_start = !manual_plan_active
        && !is_busy
        && !sharing
        && !manual_preparation
        && !manual_prompt_presented
        && scan_complete
        && output_is_chosen
        && (!conversion_item_indices.is_empty() || !manual_item_indices.is_empty());

    // 12. Per-item preview / plan summaries.
    let computed_items: Vec<ComputedItem> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let dec = queue_decisions[idx];
            let display = display_states[idx];
            let ready = migration_ready[idx];
            let time_cand = time_repair_candidates[idx];
            let blocking = blocking_reasons[idx].as_deref();
            let item_custom_cover = if override_flags {
                custom_cover_ids.contains(item.id.as_str())
            } else {
                item.custom_cover
            };

            let preview_risk = ready
                && (photo_time_repair
                    || (legacy_hdr && item.hdr.contains("HDR") && item.hdr != HONOR_HDR_LABEL)
                    || (item.hdr == HONOR_HDR_LABEL
                        && (honor_ehdr_enabled || item.private_hdr_supported != Some(true))));

            let anticipated_status: String = if let Some(reason) = blocking {
                format!("不会转换：{reason}")
            } else if preview_risk {
                if item.hdr == HONOR_HDR_LABEL && item.private_hdr_supported != Some(true) {
                    STATUS_PARTIAL_HONOR.into()
                } else {
                    STATUS_MAY_FAIL.into()
                }
            } else if ready {
                STATUS_READY.into()
            } else if is_time_only_workspace && item.capture_time_missing == Some(false) {
                STATUS_HAS_TIME.into()
            } else if dec.category == queue::State::Manual {
                STATUS_NEEDS_COVER.into()
            } else if dec.category == queue::State::Converted {
                STATUS_ALREADY_CONVERTED.into()
            } else if unconverted_export != "none" {
                STATUS_ORIGINAL_COPY.into()
            } else {
                STATUS_NOT_CONVERTED.into()
            };

            let expected_resources: &'static str = if !ready {
                if unconverted_export != "none" {
                    RES_ORIGINAL_COPY
                } else {
                    RES_NO_OUTPUT
                }
            } else if time_cand {
                RES_TIME_ONLY
            } else if item.is_motion {
                RES_MOTION
            } else if item.has_burst {
                RES_BURST
            } else {
                RES_STATIC_HDR
            };

            let anticipated_time: Option<String> =
                if photo_time_repair && item.capture_time_missing == Some(true) {
                    if let Some((instant, source)) = item_inferred[idx] {
                        let origin = match source {
                            photo_time::TimeSource::UnixTimestamp => TIME_ORIGIN_UNIX,
                            _ => TIME_ORIGIN_FILENAME,
                        };
                        let formatted = format_local_datetime(instant, zone.as_ref());
                        Some(format!("预计时间：{formatted} · {origin} · {zone_id}"))
                    } else if photo_time_synthetic {
                        Some(TIME_SYNTHETIC.into())
                    } else {
                        Some(TIME_NONE.into())
                    }
                } else {
                    None
                };

            let plan_summary = compute_plan_summary(
                item,
                item_custom_cover,
                dec,
                display,
                blocking,
                time_cand,
                direction,
                photo_time_repair,
                honor_ehdr_enabled,
                private_hdr_experiment_enabled,
                burst_membership.get(item.id.as_str()).map(|&g_idx| {
                    (
                        burst_computed[g_idx].blocking_reason.as_deref(),
                        burst_computed[g_idx].choice.independent,
                    )
                }),
            );

            ComputedItem {
                id: item.id.clone(),
                static_hdr: dec.static_hdr,
                convertible: dec.convertible,
                initial_state: dec.initial_state.code(),
                category: dec.category.code(),
                display_state: display.code(),
                blocking_reason: blocking.map(str::to_string),
                is_time_repair_candidate: time_cand,
                is_migration_ready: ready,
                preview_risk,
                anticipated_status,
                expected_resources,
                anticipated_time,
                plan_summary,
            }
        })
        .collect();

    let burst_results: Vec<Value> = burst_groups
        .iter()
        .zip(&burst_computed)
        .map(|(g, c)| {
            json!({
                "id": g.id,
                "signature": g.signature,
                "selected_count": c.selected_count,
                "choice": c.choice.json(),
                "blocking_reason": c.blocking_reason,
                "is_selected": c.is_selected,
            })
        })
        .collect();

    let selected_burst_indices: Vec<usize> = burst_computed
        .iter()
        .enumerate()
        .filter(|(_, c)| c.is_selected)
        .map(|(idx, _)| idx)
        .collect();

    sync_workflow_from_req(workflow, req);
    let workflow_facts = WorkflowFacts {
        capabilities: req
            .get("capabilities")
            .map(PlatformCapabilities::from_json)
            .unwrap_or_else(PlatformCapabilities::macos),
        target_confirmed: migration_target_confirmed,
        scan_complete,
        is_busy,
        execution_active: req["execution_active"].as_bool().unwrap_or(false),
        stopping: req["stopping"].as_bool().unwrap_or(false),
        sharing,
        items_count: items.len(),
        explicit_empty: has_explicit_selection && selected_ids.is_empty(),
        scope_count: migration_scope_indices.len(),
        ready_count: migration_ready_indices.len(),
        unconverted_count: migration_unconverted_indices.len(),
        unconverted_export_enabled: unconverted_export != "none",
        unconverted_needs_folder,
        unconverted_output_set,
        output_chosen: output_is_chosen,
        has_results: req["has_results"].as_bool().unwrap_or(false),
        is_time_only_workspace,
    };
    let workflow_decision = workflow.evaluate(&workflow_facts);

    let reply = json!({
        "bursts": burst_results,
        "selected_burst_indices": selected_burst_indices,
        "migration_scope_indices": migration_scope_indices,
        "migration_ready_indices": migration_ready_indices,
        "migration_unconverted_indices": migration_unconverted_indices,
        "manual_item_indices": manual_item_indices,
        "conversion_item_indices": conversion_item_indices,
        "motion_count": motion_count,
        "issue_count": issue_count,
        "available_live": available_live,
        "available_burst": available_burst,
        "available_honor_ehdr": available_honor_ehdr,
        "available_hdr": available_hdr,
        "available_time": available_time,
        "available_metadata_time": available_metadata_time,
        "is_time_only_workspace": is_time_only_workspace,
        "can_review_migration": can_review_migration,
        "can_approve_migration": can_approve_migration,
        "unconverted_needs_folder": unconverted_needs_folder,
        "can_start": can_start,
        "workflow": workflow_decision.to_json(),
    });

    (reply, computed_items)
}

fn apply_plan_filters(
    reply: &mut Value,
    items: &[PlanItemInput],
    computed: &[ComputedItem],
    search_haystacks: Option<&[String]>,
    selected_ids: &HashSet<String>,
    req: &Value,
) {
    let queue_scope = req["queue_scope"].as_str().unwrap_or("ready");
    let feature_filters: Vec<&str> = req["feature_filters"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let search = req["search"].as_str().unwrap_or("");
    let source_filter = req["source_filter"].as_str().filter(|p| !p.is_empty());
    // 12. Per-scope visible indices and hidden selection count.
    let source_prefix = source_filter.map(|p| {
        if p.ends_with('/') {
            p.to_string()
        } else {
            format!("{p}/")
        }
    });
    let search_lower = if search.is_empty() {
        String::new()
    } else {
        search.to_lowercase()
    };
    let mut scopes: HashMap<&str, Vec<usize>> = SCOPES
        .into_iter()
        .map(|scope| (scope, Vec::new()))
        .collect();
    let mut visible_selected = HashSet::new();
    for (idx, (item, row)) in items.iter().zip(computed).enumerate() {
        if !feature_filters.iter().all(|f| feature_matches(f, item)) {
            continue;
        }
        if let (Some(exact), Some(prefix)) = (source_filter, source_prefix.as_deref()) {
            if item.id != exact && !item.id.starts_with(prefix) {
                continue;
            }
        }
        if !search_lower.is_empty() {
            let matches = if let Some(haystacks) = search_haystacks {
                haystacks[idx].contains(&search_lower)
            } else {
                format!("{} {} {}", item.name, item.relative, item.manufacturer)
                    .to_lowercase()
                    .contains(&search_lower)
            };
            if !matches {
                continue;
            }
        }
        scopes.get_mut("all").unwrap().push(idx);
        let scope = category_scope(row.category);
        if let Some(scope) = scope {
            scopes.get_mut(scope).unwrap().push(idx);
        }
        if (queue_scope == "all" || scope == Some(queue_scope)) && selected_ids.contains(&item.id) {
            visible_selected.insert(item.id.as_str());
        }
    }
    reply["visible_indices"] = json!(scopes);
    reply["hidden_selection_count"] = json!(selected_ids.len() - visible_selected.len());
}

fn encode_plan_items(
    reply: &mut Value,
    computed_items: &[ComputedItem],
    prev_items: Option<&[ComputedItem]>,
) {
    if let Some(prev) = prev_items {
        let changed: Vec<Value> = if std::ptr::eq(computed_items, prev) {
            Vec::new()
        } else {
            computed_items
                .iter()
                .enumerate()
                .filter(|(idx, cur)| *cur != &prev[*idx])
                .map(|(idx, cur)| cur.to_json(Some(idx)))
                .collect()
        };
        reply["items_mode"] = json!("delta");
        reply["changed_items"] = Value::Array(changed);
    } else {
        let full: Vec<Value> = computed_items.iter().map(|c| c.to_json(None)).collect();
        reply["items_mode"] = json!("full");
        reply["items"] = Value::Array(full);
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_plan_summary(
    item: &PlanItemInput,
    custom_cover: bool,
    dec: queue::Decision,
    display: queue::State,
    blocking: Option<&str>,
    time_cand: bool,
    direction: &str,
    photo_time_repair: bool,
    honor_ehdr_enabled: bool,
    private_hdr_experiment_enabled: bool,
    burst_info: Option<(Option<&str>, bool)>,
) -> String {
    if let Some(reason) = blocking {
        return reason.to_string();
    }
    if display == queue::State::Copied {
        return PLAN_COPIED.into();
    }
    if dec.category == queue::State::Converted {
        return PLAN_ALREADY_CONVERTED.into();
    }
    if item.has_origin && !item.is_motion && !item.has_burst {
        return PLAN_LIBRARY_STATIC.into();
    }
    if item.has_burst {
        if item.burst_supported != Some(true) {
            return item.burst_reason.clone();
        }
        if let Some((burst_blocking, independent)) = burst_info {
            if let Some(reason) = burst_blocking {
                return reason.to_string();
            }
            return if independent {
                PLAN_BURST_INDEPENDENT.into()
            } else {
                PLAN_BURST_GROUP.into()
            };
        }
    }
    if dec.category == queue::State::Manual {
        return PLAN_MANUAL.into();
    }
    if time_cand {
        return PLAN_TIME_REPAIR.into();
    }
    if photo_time_repair
        && direction != "to-apple"
        && item.is_motion
        && item.capture_time_missing == Some(true)
    {
        return PLAN_TIME_UNSUPPORTED_MOTION.into();
    }
    if !dec.convertible || dec.category == queue::State::Inspect {
        return if item.detail.is_empty() {
            PLAN_UNCONVERTIBLE_DEFAULT.into()
        } else {
            item.detail.clone()
        };
    }
    if !item.is_motion {
        return PLAN_STATIC_HDR.into();
    }
    let mut parts: Vec<&str> = vec![
        if direction == "to-apple" {
            PLAN_LIVE_TO_APPLE
        } else {
            PLAN_LIVE_TO_OTHER
        },
        PLAN_LIVE_KEEP,
    ];
    if item.hdr == HONOR_HDR_LABEL {
        if item.private_hdr_supported == Some(true) {
            parts.push(if honor_ehdr_enabled {
                PLAN_HONOR_EHDR_ON
            } else {
                PLAN_HONOR_EHDR_OFF
            });
        } else {
            parts.push(PLAN_HONOR_UNVERIFIED);
        }
    } else if contains_ci(&item.hdr, "HDR") {
        parts.push(if private_hdr_experiment_enabled {
            PLAN_HDR_EXPERIMENT_ON
        } else {
            PLAN_HDR_STANDARD
        });
    }
    if custom_cover {
        parts.push(PLAN_CUSTOM_COVER_NO_HDR);
    }
    parts.join("；")
}

fn compute_burst_info(req: &Value) -> Result<Value> {
    let group = BurstGroupInput::from_json(&req["group"]);
    let choices = parse_burst_choices(&req["burst_choices"]);
    let has_explicit_selection = req["has_explicit_selection"].as_bool().unwrap_or(false);
    let selected_ids = parse_string_set(&req["selected_ids"]);
    let direction = req["direction"].as_str().unwrap_or("to-apple");
    let choice = effective_burst_choice(&group, &choices);
    let selected_count = burst_selected_count(&group, has_explicit_selection, &selected_ids);
    let reason = burst_blocking_reason(&group, &choice, selected_count, direction);
    Ok(json!({
        "choice": choice.json(),
        "selected_count": selected_count,
        "blocking_reason": reason,
        "is_selected": selected_count > 0 && group.supported,
    }))
}

fn burst_choice_update(req: &Value) -> Result<Value> {
    let group = BurstGroupInput::from_json(&req["group"]);
    let groups: Vec<BurstGroupInput> = req["burst_groups"]
        .as_array()
        .map(|a| a.iter().map(BurstGroupInput::from_json).collect())
        .unwrap_or_default();
    let known = groups
        .iter()
        .any(|g| g.id == group.id && g.signature == group.signature);
    if !known {
        return Ok(json!({ "updated": false }));
    }
    let choices = parse_burst_choices(&req["burst_choices"]);
    let mut choice = effective_burst_choice(&group, &choices);
    if let Some(rep) = req["representative"].as_str() {
        if group.members.iter().any(|m| m == rep) {
            choice.representative = Some(rep.to_string());
        }
    }
    if let Some(ind) = req["independent"].as_bool() {
        choice.independent = ind;
    }
    Ok(json!({
        "updated": true,
        "group_id": group.id,
        "choice": choice.json(),
    }))
}

fn burst_choices_prune(req: &Value) -> Result<Value> {
    let groups: Vec<BurstGroupInput> = req["burst_groups"]
        .as_array()
        .map(|a| a.iter().map(BurstGroupInput::from_json).collect())
        .unwrap_or_default();
    let signatures: HashMap<&str, &str> = groups
        .iter()
        .map(|g| (g.id.as_str(), g.signature.as_str()))
        .collect();
    let choices = parse_burst_choices(&req["burst_choices"]);
    let mut kept = Map::new();
    for (id, choice) in choices {
        if signatures.get(id.as_str()) == Some(&choice.signature.as_str()) {
            kept.insert(id, choice.json());
        }
    }
    Ok(json!({ "burst_choices": kept }))
}

fn selection_transition(req: &Value) -> Result<Value> {
    let mut selected = parse_string_set(&req["selected_ids"]);
    let mut explicit = req["has_explicit_selection"].as_bool().unwrap_or(false);
    let (added, removed) = apply_selection(req, &mut selected, &mut explicit)?;
    let mut selected_sorted: Vec<_> = selected.into_iter().collect();
    selected_sorted.sort();
    Ok(json!({
        "selected_ids": selected_sorted,
        "has_explicit_selection": explicit,
        "added_ids": added,
        "removed_ids": removed,
    }))
}

fn apply_selection(
    req: &Value,
    selected: &mut HashSet<String>,
    has_explicit: &mut bool,
) -> Result<(Vec<String>, Vec<String>)> {
    let action = req["action"]
        .as_str()
        .ok_or_else(|| Error::new("Missing selection action"))?;
    if action == "toggle" {
        let id = req["id"]
            .as_str()
            .ok_or_else(|| Error::new("Missing item id"))?;
        *has_explicit = true;
        if selected.remove(id) {
            return Ok((Vec::new(), vec![id.to_string()]));
        }
        selected.insert(id.to_string());
        return Ok((vec![id.to_string()], Vec::new()));
    }
    if action == "remove" {
        let mut removed: Vec<_> = parse_string_set(&req["ids"])
            .into_iter()
            .filter(|id| selected.remove(id))
            .collect();
        removed.sort();
        return Ok((Vec::new(), removed));
    }

    let before = selected.clone();
    match action {
        "set_explicit" => {
            let valid = parse_string_set(&req["valid_ids"]);
            let incoming = parse_string_set(&req["ids"]);
            *selected = incoming.intersection(&valid).cloned().collect();
            *has_explicit = true;
        }
        "select_burst" => {
            let members = parse_string_set(&req["member_ids"]);
            let flag = req["selected"].as_bool().unwrap_or(false);
            if !*has_explicit {
                for id in parse_string_set(&req["migration_scope_ids"]) {
                    selected.insert(id);
                }
            }
            *has_explicit = true;
            for m in members {
                if flag {
                    selected.insert(m);
                } else {
                    selected.remove(&m);
                }
            }
        }
        "set_burst_member" => {
            let member = req["member_id"]
                .as_str()
                .ok_or_else(|| Error::new("Missing member_id"))?;
            let flag = req["selected"].as_bool().unwrap_or(false);
            if !*has_explicit {
                for id in parse_string_set(&req["migration_scope_ids"]) {
                    selected.insert(id);
                }
            }
            *has_explicit = true;
            if flag {
                selected.insert(member.to_string());
            } else {
                selected.remove(member);
            }
        }
        "select_all_visible" => {
            let valid = parse_string_set(&req["valid_ids"]);
            let visible = parse_string_set(&req["visible_ids"]);
            let merged: HashSet<String> = selected.union(&visible).cloned().collect();
            *selected = merged.intersection(&valid).cloned().collect();
            *has_explicit = true;
        }
        "clear" => {
            selected.clear();
            *has_explicit = false;
        }
        _ => return Err(Error::new(format!("Unknown selection action: {action}"))),
    }

    let mut added: Vec<String> = selected.difference(&before).cloned().collect();
    added.sort();
    let mut removed: Vec<String> = before.difference(&selected).cloned().collect();
    removed.sort();

    Ok((added, removed))
}

fn settings_transition(req: &Value) -> Result<Value> {
    let action = req["action"]
        .as_str()
        .ok_or_else(|| Error::new("Missing settings action"))?;
    match action {
        "update" => {
            let prev_dir = req["previous_direction"].as_str().unwrap_or("to-apple");
            let next_dir = req["next_direction"].as_str().unwrap_or("to-apple");
            let is_busy = req["is_busy"].as_bool().unwrap_or(false);
            let direction_changed = prev_dir != next_dir;
            if is_busy && !direction_changed {
                return Ok(json!({ "allowed": false }));
            }
            let has_saved = req["has_saved_output_choice"].as_bool().unwrap_or(false);
            let default_dest = if next_dir == "to-apple" {
                "ask"
            } else {
                "folder"
            };
            let photo_time_was_on = req["photo_time_was_on"].as_bool().unwrap_or(false);
            let photo_time_is_on = req["photo_time_is_on"].as_bool().unwrap_or(false);
            let has_photo_time_ref = req["has_photo_time_reference"].as_bool().unwrap_or(false);
            let init_photo_time = photo_time_is_on && (!photo_time_was_on || !has_photo_time_ref);
            Ok(json!({
                "allowed": true,
                "direction_changed": direction_changed,
                "save_previous_output": direction_changed,
                "restore_saved_output": direction_changed && has_saved,
                "default_destination": default_dest,
                "reset_migration_export": direction_changed,
                "init_photo_time_reference": init_photo_time,
            }))
        }
        "select_delivery_mode" => {
            let direction = req["direction"].as_str().unwrap_or("to-apple");
            let value = req["value"].as_str().unwrap_or("");
            let current_dest = req["current_destination"].as_str().unwrap_or("ask");
            let current_confirmed = req["current_output_confirmed"].as_bool() == Some(true);
            let offered: Vec<&str> = req["destinations"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if !core_settings::exports_android(direction) || !offered.contains(&value) {
                return Ok(json!({ "allowed": false }));
            }
            let confirmed_folder = current_confirmed && !core_settings::uses_cache(current_dest);
            let output_confirmed = core_settings::uses_cache(value) || confirmed_folder;
            Ok(json!({
                "allowed": true,
                "destination": value,
                "output_confirmed": output_confirmed,
            }))
        }
        "confirm_output" => {
            let direction = req["direction"].as_str().unwrap_or("to-apple");
            let destination = req["destination"].as_str().unwrap_or("");
            let export_mode = req["export_mode"].as_str().unwrap_or("livephoto");
            let has_folder = req["has_folder"].as_bool().unwrap_or(false);
            let album_title = req["album_title"].as_str().unwrap_or("");
            let valid_dest = matches!(destination, "folder" | "photos" | "folderAndPhotos");
            if direction != "to-apple"
                || !valid_dest
                || (export_mode == "auxiliary-only" && destination != "folder")
            {
                return Ok(json!({ "allowed": false }));
            }
            if destination != "photos" && !has_folder {
                return Ok(json!({ "allowed": false }));
            }
            if core_settings::imports_photos(destination) && album_title.trim().is_empty() {
                return Ok(json!({ "allowed": false }));
            }
            Ok(json!({
                "allowed": true,
                "needs_folder_validation": destination != "photos",
            }))
        }
        "select_cover" => {
            let direction = req["direction"].as_str().unwrap_or("to-apple");
            let index = req["index"].as_i64();
            if direction != "to-apple" || index.is_some_and(|i| i < 0) {
                return Ok(json!({ "allowed": false }));
            }
            Ok(json!({
                "allowed": true,
                "set_track_primary": index.is_some(),
            }))
        }
        "confirm_manual_frame" => {
            let direction = req["direction"].as_str().unwrap_or("to-apple");
            let requires_manual = req["requires_manual_frame"].as_bool().unwrap_or(false);
            let track_index = req["track_index"].as_i64().unwrap_or(-1);
            let frame_index = req["frame_index"].as_i64().unwrap_or(-1);
            let version_matches = req["version_matches"].as_bool().unwrap_or(false);
            let signature_matches = req["signature_matches"].as_bool().unwrap_or(false);
            if direction != "to-apple"
                || !requires_manual
                || !version_matches
                || !signature_matches
                || track_index != 0
                || frame_index < 0
            {
                return Ok(json!({
                    "allowed": false,
                    "notice": NOTICE_MANUAL_FRAME_CHANGED,
                }));
            }
            Ok(json!({
                "allowed": true,
                "clear_cover_selection": true,
                "clear_manual_midpoint": true,
                "track": "primary",
                "export_mode": "livephoto",
            }))
        }
        _ => Err(Error::new(format!("Unknown settings action: {action}"))),
    }
}

fn start_preflight(req: &Value) -> Result<Value> {
    let can_start = req["can_start"].as_bool().unwrap_or(false);
    let is_preview = req["is_preview"].as_bool().unwrap_or(false);
    let manual_prompt_presented = req["manual_prompt_presented"].as_bool().unwrap_or(false);
    let manual_preparation = req["manual_preparation"].as_bool().unwrap_or(false);
    if !can_start || is_preview || manual_prompt_presented || manual_preparation {
        return Ok(json!({ "decision": "ignore" }));
    }
    let burst_approved = req["burst_approved"].as_bool().unwrap_or(false);
    let has_selected_bursts = req["has_selected_burst_groups"].as_bool().unwrap_or(false);
    if !burst_approved && has_selected_bursts {
        return Ok(json!({ "decision": "burst_review" }));
    }
    let queue_scope = req["queue_scope"].as_str().unwrap_or("ready");
    let follows_results = queue_scope == "ready";
    let has_manual_items = req["has_manual_items"].as_bool().unwrap_or(false);
    if queue_scope == "ready" && has_manual_items {
        return Ok(json!({
            "decision": "manual_prompt",
            "follows_results": follows_results,
            "next_queue_scope": "manual",
        }));
    }
    Ok(json!({
        "decision": "launch",
        "follows_results": follows_results,
    }))
}

fn launch_validate(req: &Value) -> Result<Value> {
    let target_ids = parse_string_set(&req["target_ids"]);
    let changed_ids = parse_string_set(&req["changed_ids"]);
    if !changed_ids.is_disjoint(&target_ids) {
        return Ok(json!({
            "allowed": false,
            "notice": NOTICE_SOURCES_CHANGED,
        }));
    }
    if target_ids.is_empty() {
        return Ok(json!({
            "allowed": false,
            "notice": NOTICE_NO_CONVERTIBLE_SELECTED,
        }));
    }
    Ok(json!({ "allowed": true }))
}

fn recover_review(req: &Value) -> Result<Value> {
    let notice = req["notice"].as_str();
    let has_error = req["has_error"].as_bool().unwrap_or(false);
    let sources_changed = req["sources_changed"].as_bool().unwrap_or(false);
    let can_rescan = req["can_rescan"].as_bool().unwrap_or(false);
    let can_review_migration = req["can_review_migration"].as_bool().unwrap_or(false);
    let migration_target_confirmed = req["migration_target_confirmed"].as_bool().unwrap_or(false);

    let message = if let Some(n) = notice {
        n.to_string()
    } else if has_error {
        NOTICE_UNSTARTED_ERROR.to_string()
    } else {
        NOTICE_REVIEW_CHANGED.to_string()
    };

    if sources_changed && can_rescan {
        Ok(json!({
            "action": "rescan",
            "next_step": "importPhotos",
            "message": message,
        }))
    } else {
        let next_step = if can_review_migration {
            "preview"
        } else if migration_target_confirmed {
            "importPhotos"
        } else {
            "direction"
        };
        Ok(json!({
            "action": "navigate",
            "next_step": next_step,
            "message": message,
        }))
    }
}

fn finish_delivery(req: &Value) -> Result<Value> {
    let cancelled = req["cancelled"].as_bool().unwrap_or(false);
    let failed_count = req["failed_count"].as_u64().unwrap_or(0);
    let (phase, status) = if cancelled {
        ("stopped", DELIVERY_STOPPED)
    } else if failed_count > 0 {
        ("completed", DELIVERY_PARTIAL)
    } else {
        ("completed", DELIVERY_COMPLETE)
    };
    Ok(json!({
        "phase": phase,
        "status": status,
    }))
}

fn record_original_export(req: &Value) -> Result<Value> {
    let files = req["files"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut updates = Vec::new();
    for entry in files {
        let mut sources: Vec<String> = entry["sources"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(s) = entry["source"].as_str() {
            if !sources.iter().any(|x| x == s) {
                sources.push(s.to_string());
            }
        }
        let status = entry["status"].as_str().unwrap_or("未完成");
        let title = match status {
            "copied" => "已生成副本",
            "resumed" => "已校验复用",
            "skipped" => "已跳过",
            "failed" => "失败",
            other => other,
        };
        let detail = entry["detail"].as_str();
        let original_delivery = if req["target"] == "photos" {
            format!("原片入册：{}", detail.unwrap_or(title))
        } else {
            match detail {
                Some(d) => format!("原样导出：{title} · {d}"),
                None => format!("原样导出：{title}"),
            }
        };
        let original_export_state = match status {
            "copied" | "resumed" => Some("copied"),
            other => queue::State::from_code(other).map(queue::State::code),
        };
        let original_export_output = entry["output"].as_str();
        updates.push(json!({
            "sources": sources,
            "original_delivery": original_delivery,
            "original_export_state": original_export_state,
            "original_export_output": original_export_output,
        }));
    }
    Ok(json!({ "updates": updates }))
}

fn append_sources_plan(req: &Value) -> Result<Value> {
    let existing_sources: Vec<String> = req["existing_sources"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let mut known_origins: HashSet<String> = req["existing_origin_identities"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let incoming_origins = req["incoming_origin_identities"].as_object();
    let mut incoming_accepted: HashSet<String> = HashSet::new();
    if let Some(arr) = req["incoming_paths"].as_array() {
        for item in arr {
            let Some(path) = item.as_str() else { continue };
            if let Some(identity) = incoming_origins
                .and_then(|m| m.get(path))
                .and_then(Value::as_str)
            {
                if !known_origins.insert(identity.to_string()) {
                    continue;
                }
            }
            incoming_accepted.insert(path.to_string());
        }
    }
    let mut merged_set: HashSet<String> = existing_sources.iter().cloned().collect();
    for p in &incoming_accepted {
        merged_set.insert(p.clone());
    }
    let mut merged: Vec<String> = merged_set.into_iter().collect();
    merged.sort();
    if merged.is_empty() {
        return Ok(json!({ "status": "empty" }));
    }
    let mut existing_sorted = existing_sources.clone();
    existing_sorted.sort();
    if merged == existing_sorted {
        return Ok(json!({
            "status": "unchanged",
            "message": NOTICE_SOURCES_ALREADY_PRESENT,
        }));
    }
    let was_empty = existing_sources.is_empty();
    let label = req["label"].as_str();
    let source_label = if was_empty {
        if let Some(l) = label {
            l.to_string()
        } else if merged.len() == 1 {
            std::path::Path::new(&merged[0])
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| merged[0].clone())
        } else {
            format!("{} 个文件／文件夹", merged.len())
        }
    } else {
        format!("多处来源 · {} 项", merged.len())
    };
    let mut accepted_list: Vec<String> = incoming_accepted.into_iter().collect();
    accepted_list.sort();
    let direction = req["direction"].as_str().unwrap_or("to-apple");
    let default_output_suffix = if core_settings::exports_android(direction) {
        " Motion Photos"
    } else {
        " Live Photos"
    };
    Ok(json!({
        "status": "changed",
        "merged": merged,
        "accepted": accepted_list,
        "source_label": source_label,
        "default_output_suffix": default_output_suffix,
    }))
}

fn import_scope_description(
    direction: &str,
    caps: crate::engine::direction_catalog::PlatformCapabilities,
) -> &'static str {
    crate::engine::direction_catalog::import_scope_description(direction, caps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_motion_item(id: &str, name: &str) -> Value {
        json!({
            "id": id,
            "name": name,
            "relative": name,
            "manufacturer": "Google",
            "detail": "",
            "hdr": "SDR",
            "hdr_kind": "sdr",
            "motion": true,
            "static": false,
            "allows_static_hdr": true,
            "cover": "0.400000 秒",
            "extension": "jpg",
            "manual_cover": false,
            "custom_cover": false,
            "manual_midpoint": false,
            "has_origin": false,
            "original_stem": name.trim_end_matches(".jpg"),
        })
    }

    fn base_plan_req(items: Value) -> Value {
        json!({
            "op": "plan",
            "items": items,
            "settings": {
                "direction": "to-apple",
                "destination": "folder",
                "output_confirmed": true,
                "export_mode": "livephoto",
                "track": "primary",
                "missing_time": "error",
                "container": "jpeg",
                "legacy_hdr": false,
                "honor_ehdr": false,
                "honor_ehdr_enabled": false,
                "private_hdr_experiment_available": true,
                "private_hdr_experiment_enabled": false,
            },
            "burst_groups": [],
            "burst_choices": {},
            "selected_ids": [],
            "has_explicit_selection": false,
            "queue_scope": "ready",
            "feature_filters": [],
            "search": "",
            "unconverted_export": "none",
            "unconverted_output_set": false,
            "migration_target_confirmed": true,
            "scan_complete": true,
            "is_busy": false,
            "sharing": false,
            "output_is_chosen": true,
            "manual_plan_active": false,
            "manual_preparation": false,
            "manual_prompt_presented": false,
            "default_time_zone": "UTC",
        })
    }

    #[test]
    fn plan_filters_counts_and_readiness() {
        let mut req = base_plan_req(json!([
            sample_motion_item("/a/IMG_1.jpg", "IMG_1.jpg"),
            {
                "id": "/b/STATIC_2.jpg",
                "name": "STATIC_2.jpg",
                "relative": "sub/STATIC_2.jpg",
                "manufacturer": "Apple",
                "detail": "",
                "hdr": "Ultra HDR",
                "hdr_kind": "ultra_hdr",
                "motion": false,
                "static": true,
                "allows_static_hdr": true,
                "cover": "—",
                "extension": "jpg",
                "manual_cover": false,
                "custom_cover": false,
                "manual_midpoint": false,
                "has_origin": false,
                "original_stem": "STATIC_2",
            }
        ]));
        req["feature_filters"] = json!(["live"]);
        req["has_explicit_selection"] = json!(true);
        req["selected_ids"] = json!(["/a/IMG_1.jpg", "/b/STATIC_2.jpg"]);
        let out = handle_request(&req).unwrap();
        assert_eq!(out["motion_count"], 2);
        assert_eq!(out["available_live"], true);
        assert_eq!(out["available_hdr"], true);
        assert_eq!(out["visible_indices"]["all"], json!([0]));
        assert_eq!(out["hidden_selection_count"], 1);
        assert_eq!(out["items"][0]["is_migration_ready"], true);
        assert_eq!(out["items"][0]["anticipated_status"], STATUS_READY);
        // Static Ultra HDR is blocked when legacy_hdr is false.
        assert_eq!(out["items"][1]["is_migration_ready"], false);
        assert!(out["items"][1]["anticipated_status"]
            .as_str()
            .unwrap()
            .starts_with("不会转换："));
    }

    #[test]
    fn burst_group_blocking_and_choice_rules() {
        let group = json!({
            "id": "g1",
            "signature": "sig1",
            "representative": "/p/1.jpg",
            "supported": true,
            "ordered": true,
            "reason": "",
            "members": [{"source": "/p/1.jpg"}, {"source": "/p/2.jpg"}]
        });
        // Partial selection without independent mode is blocked.
        let info = handle_request(&json!({
            "op": "burst-info",
            "group": group,
            "burst_choices": {},
            "has_explicit_selection": true,
            "selected_ids": ["/p/1.jpg"],
            "direction": "to-apple"
        }))
        .unwrap();
        assert_eq!(info["selected_count"], 1);
        assert_eq!(info["blocking_reason"], BURST_PARTIAL);

        // Explicit independent mode unblocks partial selection.
        let updated = handle_request(&json!({
            "op": "burst-choice-update",
            "group": group,
            "burst_groups": [group],
            "burst_choices": {},
            "independent": true
        }))
        .unwrap();
        assert_eq!(updated["updated"], true);
        let info2 = handle_request(&json!({
            "op": "burst-info",
            "group": group,
            "burst_choices": {"g1": updated["choice"]},
            "has_explicit_selection": true,
            "selected_ids": ["/p/1.jpg"],
            "direction": "to-apple"
        }))
        .unwrap();
        assert!(info2["blocking_reason"].is_null());

        // Non-Apple direction blocks burst.
        let info3 = handle_request(&json!({
            "op": "burst-info",
            "group": group,
            "burst_choices": {},
            "has_explicit_selection": false,
            "selected_ids": [],
            "direction": "to-android"
        }))
        .unwrap();
        assert_eq!(info3["blocking_reason"], BURST_APPLE_ONLY);
    }

    #[test]
    fn selection_and_preflight_transitions() {
        let sel = handle_request(&json!({
            "op": "selection-transition",
            "action": "select_burst",
            "selected_ids": [],
            "has_explicit_selection": false,
            "migration_scope_ids": ["/a", "/b", "/c"],
            "member_ids": ["/b"],
            "selected": false
        }))
        .unwrap();
        assert_eq!(sel["has_explicit_selection"], true);
        assert_eq!(sel["selected_ids"], json!(["/a", "/c"]));
        assert_eq!(sel["added_ids"], json!(["/a", "/c"]));

        let pre = handle_request(&json!({
            "op": "start-preflight",
            "can_start": true,
            "is_preview": false,
            "manual_prompt_presented": false,
            "manual_preparation": false,
            "burst_approved": false,
            "has_selected_burst_groups": false,
            "queue_scope": "ready",
            "has_manual_items": true
        }))
        .unwrap();
        assert_eq!(pre["decision"], "manual_prompt");
        assert_eq!(pre["follows_results"], true);
        assert_eq!(pre["next_queue_scope"], "manual");
    }

    #[test]
    fn settings_and_recovery_and_export_record() {
        let st = handle_request(&json!({
            "op": "settings-transition",
            "action": "update",
            "previous_direction": "to-apple",
            "next_direction": "to-android",
            "is_busy": true,
            "has_saved_output_choice": false,
            "photo_time_was_on": false,
            "photo_time_is_on": true,
            "has_photo_time_reference": false
        }))
        .unwrap();
        assert_eq!(st["allowed"], true);
        assert_eq!(st["direction_changed"], true);
        assert_eq!(st["default_destination"], "folder");
        assert_eq!(st["init_photo_time_reference"], true);

        let rec = handle_request(&json!({
            "op": "recover-review",
            "has_error": true,
            "sources_changed": false,
            "can_rescan": true,
            "can_review_migration": true,
            "migration_target_confirmed": true
        }))
        .unwrap();
        assert_eq!(rec["action"], "navigate");
        assert_eq!(rec["next_step"], "preview");
        assert_eq!(rec["message"], NOTICE_UNSTARTED_ERROR);

        let exp = handle_request(&json!({
            "op": "record-original-export",
            "files": [{"source": "/a.jpg", "status": "resumed", "detail": "ok", "output": "/out/a.jpg"}]
        }))
        .unwrap();
        assert_eq!(exp["updates"][0]["original_export_state"], "copied");
        assert_eq!(
            exp["updates"][0]["original_delivery"],
            "原样导出：已校验复用 · ok"
        );
    }

    #[test]
    fn time_repair_anticipated_time_in_utc() {
        let mut req = base_plan_req(json!([{
            "id": "/a/IMG_20240102_030405.jpg",
            "name": "IMG_20240102_030405.jpg",
            "relative": "IMG_20240102_030405.jpg",
            "manufacturer": "Unknown",
            "detail": "",
            "hdr": "SDR",
            "hdr_kind": "sdr",
            "motion": false,
            "static": true,
            "allows_static_hdr": true,
            "cover": "—",
            "extension": "jpg",
            "capture_time_missing": true,
            "manual_cover": false,
            "custom_cover": false,
            "manual_midpoint": false,
            "has_origin": false,
            "original_stem": "IMG_20240102_030405",
        }]));
        req["settings"]["photo_time_repair"] = json!(true);
        req["settings"]["photo_time_zone"] = json!("UTC");
        let out = handle_request(&req).unwrap();
        assert_eq!(out["is_time_only_workspace"], true);
        assert_eq!(out["items"][0]["is_time_repair_candidate"], true);
        assert_eq!(out["items"][0]["is_migration_ready"], true);
        assert_eq!(
            out["items"][0]["anticipated_time"],
            "预计时间：2024:01:02 03:04:05 · 文件名候选，待核对 · UTC"
        );
    }

    #[test]
    fn same_location_cache_delivery_needs_no_folder() {
        let mut req = base_plan_req(json!([
            {
                "id": "/a/live.jpg",
                "name": "live.jpg",
                "relative": "live.jpg",
                "manufacturer": "Google",
                "detail": "",
                "hdr": "SDR",
                "motion": true,
                "static": false,
                "allows_static_hdr": true,
                "cover": "0.0 秒",
                "extension": "jpg",
                "manual_cover": false,
                "custom_cover": false,
                "manual_midpoint": false,
                "has_origin": false,
                "original_stem": "live",
            },
            {
                "id": "/a/static.jpg",
                "name": "static.jpg",
                "relative": "static.jpg",
                "manufacturer": "Unknown",
                "detail": "",
                "hdr": "SDR",
                "motion": false,
                "static": true,
                "allows_static_hdr": true,
                "cover": "—",
                "extension": "jpg",
                "manual_cover": false,
                "custom_cover": false,
                "manual_midpoint": false,
                "has_origin": false,
                "original_stem": "static",
            }
        ]));
        req["settings"]["destination"] = json!("photos");
        req["output_is_chosen"] = json!(true);
        req["unconverted_export"] = json!("sameLocation");
        req["unconverted_output_set"] = json!(false);
        let allowed = handle_request(&req).unwrap();
        assert_eq!(allowed["can_approve_migration"], true);
        assert_eq!(allowed["unconverted_needs_folder"], false);

        req["unconverted_export"] = json!("separateLocation");
        let blocked = handle_request(&req).unwrap();
        assert_eq!(blocked["can_approve_migration"], false);
        assert_eq!(blocked["unconverted_needs_folder"], true);

        req["unconverted_output_set"] = json!(true);
        let allowed = handle_request(&req).unwrap();
        assert_eq!(allowed["can_approve_migration"], true);
    }

    #[test]
    fn workspace_session_matches_stateless_and_emits_deltas() {
        let items = json!([
            {
                "id": "/a/live_01.jpg",
                "name": "live_01.jpg",
                "relative": "live_01.jpg",
                "manufacturer": "Google",
                "detail": "",
                "hdr": "Ultra HDR",
                "hdr_kind": "ultra-hdr",
                "motion": true,
                "static": false,
                "allows_static_hdr": true,
                "cover": "0.4s",
                "extension": "jpg",
                "has_origin": false,
                "original_stem": "live_01",
            },
            {
                "id": "/a/manual_02.jpg",
                "name": "manual_02.jpg",
                "relative": "manual_02.jpg",
                "manufacturer": "华为",
                "detail": "",
                "hdr": "SDR",
                "hdr_kind": "sdr",
                "motion": true,
                "static": false,
                "allows_static_hdr": true,
                "cover": "未确定（需选帧）",
                "extension": "jpg",
                "has_origin": false,
                "original_stem": "manual_02",
            },
            {
                "id": "/a/still_03.jpg",
                "name": "still_03.jpg",
                "relative": "still_03.jpg",
                "manufacturer": "小米",
                "detail": "",
                "hdr": "SDR",
                "hdr_kind": "sdr",
                "motion": false,
                "static": true,
                "allows_static_hdr": true,
                "cover": "—",
                "extension": "jpg",
                "has_origin": false,
                "original_stem": "still_03",
            }
        ]);

        let session = WorkspaceSession::new();
        let sync = session
            .handle_request(&json!({
                "op": "sync_items",
                "items": items,
                "burst_groups": [],
            }))
            .unwrap();
        assert_eq!(sync["ok"], true);
        assert_eq!(sync["items_count"], 3);
        assert_eq!(sync["generation"], 1);

        // First plan returns full items and matches stateless handle_request.
        let mut plan_req = base_plan_req(json!([]));
        plan_req.as_object_mut().unwrap().remove("items");
        plan_req["diff_items"] = json!(true);
        plan_req["manual_cover_ids"] = json!([]);
        plan_req["custom_cover_ids"] = json!([]);
        plan_req["manual_midpoint_ids"] = json!([]);

        let full = session.handle_request(&plan_req).unwrap();
        assert_eq!(full["items_mode"], "full");
        assert_eq!(full["items"].as_array().unwrap().len(), 3);

        let stateless = handle_request(&base_plan_req(items.clone())).unwrap();
        assert_eq!(full["items"], stateless["items"]);
        assert_eq!(full["visible_indices"], stateless["visible_indices"]);
        assert_eq!(full["motion_count"], stateless["motion_count"]);

        // Search keystroke emits delta with 0 changed items, updated visible_indices.
        let mut search_req = plan_req.clone();
        search_req["search"] = json!("live_01");
        let delta_search = session.handle_request(&search_req).unwrap();
        assert_eq!(delta_search["items_mode"], "delta");
        assert!(delta_search["changed_items"].as_array().unwrap().is_empty());
        assert_eq!(delta_search["visible_indices"]["all"], json!([0]));

        // Setting manual_cover_ids flips item 1 from manual -> ready and emits only index 1.
        let mut cover_req = plan_req.clone();
        cover_req["manual_cover_ids"] = json!(["/a/manual_02.jpg"]);
        let delta_cover = session.handle_request(&cover_req).unwrap();
        assert_eq!(delta_cover["items_mode"], "delta");
        let changed = delta_cover["changed_items"].as_array().unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0]["index"], 1);
        assert_eq!(changed[0]["category"], "ready");
    }

    #[test]
    fn session_selection_and_filters_match_snapshot_after_cancel_and_updates() {
        let session = WorkspaceSession::new();
        let ids: Vec<_> = (0..10_000)
            .map(|i| format!("/album/IMG_{i:05}.jpg"))
            .collect();
        let mut items: Vec<_> = ids
            .iter()
            .map(|id| {
                json!({
                    "id": id, "name": id, "motion": true, "cover": "0.4s", "extension": "jpg"
                })
            })
            .collect();
        session
            .handle_request(&json!({"op":"sync_items", "items": items}))
            .unwrap();
        let selected = session.handle_request(&json!({
            "op":"selection-transition", "action":"select_all_visible", "valid_ids": ids, "visible_ids": ids
        })).unwrap();
        assert_eq!(selected["added_ids"].as_array().unwrap().len(), ids.len());
        assert!(selected.get("selected_ids").is_none());
        let mut req = json!({"op":"plan", "diff_items":true, "queue_scope":"ready"});
        session.handle_request(&req).unwrap();

        let cancelled = session
            .handle_request(&json!({
                "op":"selection-transition", "action":"toggle", "id":ids[1],
            }))
            .unwrap();
        assert_eq!(
            cancelled,
            json!({
                "added_ids": [], "removed_ids": [ids[1]], "has_explicit_selection": true
            })
        );
        let scope = session.handle_request(&req).unwrap();
        assert_eq!(
            scope["migration_scope_indices"].as_array().unwrap().len(),
            ids.len() - 1
        );
        assert_eq!(scope["migration_scope_indices"][1], 2);

        req["search"] = json!("IMG_0000");
        req["feature_filters"] = json!(["live"]);
        req["source_filter"] = json!("/album");
        let filtered = session.handle_request(&req).unwrap();
        assert_eq!(filtered["changed_items"], json!([]));
        assert_eq!(
            filtered["visible_indices"]["ready"],
            json!([0, 1, 2, 3, 4, 5, 6, 7, 8, 9])
        );
        assert_eq!(filtered["hidden_selection_count"], 9_990);
        let mut snapshot = req.clone();
        snapshot["items"] = json!(items);
        snapshot["has_explicit_selection"] = json!(true);
        snapshot["selected_ids"] = json!(ids
            .iter()
            .enumerate()
            .filter_map(|(i, id)| (i != 1).then_some(id))
            .collect::<Vec<_>>());
        let expected = handle_request(&snapshot).unwrap();
        for (key, value) in expected.as_object().unwrap() {
            if key != "items_mode" && key != "items" {
                assert_eq!(&filtered[key], value, "{key}");
            }
        }

        session
            .handle_request(&json!({
                "op":"update_item_results", "updates":[{"index":0,"result_state":"converted"}]
            }))
            .unwrap();
        let updated = session.handle_request(&req).unwrap();
        assert_eq!(updated["changed_items"][0]["index"], 0);
        assert_eq!(updated["visible_indices"]["completed"], json!([0]));
        assert_eq!(updated["hidden_selection_count"], 9_991);

        items.truncate(2);
        session
            .handle_request(&json!({"op":"sync_items", "items": items}))
            .unwrap();
        session
            .handle_request(&json!({
                "op":"selection-transition", "action":"remove", "ids":&ids[2..],
            }))
            .unwrap();
        let synced = session.handle_request(&req).unwrap();
        assert_eq!(synced["migration_scope_indices"], json!([0]));
        assert_eq!(synced["hidden_selection_count"], 0);
    }

    #[test]
    fn bench_workspace_session_vs_stateless_plan_5000_items() {
        let count = 5_000usize;
        let items: Vec<Value> = (0..count)
            .map(|i| {
                let is_motion = i % 3 != 0;
                let hdr = if i % 5 == 0 { "Ultra HDR" } else { "SDR" };
                let name = format!("IMG_{i:05}.jpg");
                let manufacturer = ["Google", "小米", "三星", "荣耀"][i % 4];
                json!({
                    "id": format!("/photos/album/{name}"),
                    "name": name,
                    "relative": format!("album/IMG_{i:05}.jpg"),
                    "manufacturer": manufacturer,
                    "detail": "",
                    "hdr": hdr,
                    "hdr_kind": if hdr == "Ultra HDR" { "ultra-hdr" } else { "sdr" },
                    "motion": is_motion,
                    "static": !is_motion,
                    "allows_static_hdr": true,
                    "cover": if is_motion { "0.400000 秒" } else { "—" },
                    "extension": "jpg",
                    "capture_time_missing": i % 7 == 0,
                    "manual_cover": false,
                    "custom_cover": false,
                    "manual_midpoint": false,
                    "has_origin": false,
                    "original_stem": format!("IMG_{i:05}"),
                })
            })
            .collect();

        // Warm up & sync session.
        let session = WorkspaceSession::new();
        let sync_bytes = serde_json::to_vec(&json!({
            "op": "sync_items",
            "items": items,
            "burst_groups": [],
        }))
        .unwrap();
        let sync_val: Value = serde_json::from_slice(&sync_bytes).unwrap();
        session.handle_request(&sync_val).unwrap();

        let mut base_dyn = base_plan_req(json!([]));
        base_dyn.as_object_mut().unwrap().remove("items");
        base_dyn["diff_items"] = json!(true);
        base_dyn["manual_cover_ids"] = json!([]);
        base_dyn["custom_cover_ids"] = json!([]);
        base_dyn["manual_midpoint_ids"] = json!([]);
        let _ = session.handle_request(&base_dyn).unwrap();

        let iterations = 10u32;

        // Measure stateless full JSON round-trip (serialize req -> parse req -> compute -> serialize resp).
        let mut stateless_req = base_plan_req(Value::Array(items));
        stateless_req["has_explicit_selection"] = json!(true);
        stateless_req["selected_ids"] = json!(["/photos/album/IMG_00001.jpg"]);
        stateless_req["search"] = json!("IMG_012");

        let t0 = std::time::Instant::now();
        let mut stateless_req_bytes = 0usize;
        let mut stateless_resp_bytes = 0usize;
        for _ in 0..iterations {
            let req_bytes = serde_json::to_vec(&stateless_req).unwrap();
            stateless_req_bytes = req_bytes.len();
            let req_val: Value = serde_json::from_slice(&req_bytes).unwrap();
            let resp = handle_request(&req_val).unwrap();
            let resp_bytes = serde_json::to_vec(&resp).unwrap();
            stateless_resp_bytes = resp_bytes.len();
        }
        let stateless_ms = t0.elapsed().as_secs_f64() * 1000.0 / f64::from(iterations);

        // Measure stateful WorkspaceSession delta round-trip (serialize req -> parse req -> compute -> serialize resp).
        let mut session_req = base_dyn;
        session_req["has_explicit_selection"] = json!(true);
        session_req["selected_ids"] = json!(["/photos/album/IMG_00001.jpg"]);
        session_req["search"] = json!("IMG_012");

        let t1 = std::time::Instant::now();
        let mut session_req_bytes = 0usize;
        let mut session_resp_bytes = 0usize;
        for _ in 0..iterations {
            let req_bytes = serde_json::to_vec(&session_req).unwrap();
            session_req_bytes = req_bytes.len();
            let req_val: Value = serde_json::from_slice(&req_bytes).unwrap();
            let resp = session.handle_request(&req_val).unwrap();
            assert_eq!(resp["items_mode"], "delta");
            assert_eq!(
                resp["visible_indices"]["all"].as_array().unwrap().len(),
                100
            );
            let resp_bytes = serde_json::to_vec(&resp).unwrap();
            session_resp_bytes = resp_bytes.len();
        }
        let session_ms = t1.elapsed().as_secs_f64() * 1000.0 / f64::from(iterations);

        eprintln!(
            "[bench 5000 items] stateless={stateless_ms:.2}ms (req={stateless_req_bytes}B, resp={stateless_resp_bytes}B) vs session={session_ms:.2}ms (req={session_req_bytes}B, resp={session_resp_bytes}B) speedup={:.1}x",
            stateless_ms / session_ms.max(0.001)
        );
        assert!(session_req_bytes < stateless_req_bytes / 100);
        assert!(session_resp_bytes < stateless_resp_bytes / 10);
    }

    #[test]
    fn workspace_session_embeds_and_transitions_five_step_workflow() {
        let session = WorkspaceSession::new();
        let items = json!([
            sample_motion_item("/p/live.jpg", "live.jpg"),
            {
                "id": "/p/still.jpg",
                "name": "still.jpg",
                "relative": "still.jpg",
                "manufacturer": "Unknown",
                "detail": "",
                "hdr": "SDR",
                "hdr_kind": "sdr",
                "motion": false,
                "static": true,
                "allows_static_hdr": true,
                "cover": "—",
                "extension": "jpg",
                "capture_time_missing": false,
                "manual_cover": false,
                "custom_cover": false,
                "manual_midpoint": false,
                "has_origin": false,
                "original_stem": "still",
            }
        ]);
        session
            .handle_request(&json!({
                "op": "sync_items",
                "items": items,
                "burst_groups": [],
            }))
            .unwrap();

        // 1. Unconfirmed direction: only step 1 reachable, advance disabled.
        let mut req = base_plan_req(json!([]));
        req.as_object_mut().unwrap().remove("items");
        req["migration_target_confirmed"] = json!(false);
        req["output_is_chosen"] = json!(false);
        let p0 = session.handle_request(&req).unwrap();
        assert_eq!(p0["workflow"]["step"], "direction");
        assert_eq!(p0["workflow"]["visitable_steps"], json!(["direction"]));
        assert_eq!(p0["workflow"]["can_advance"], false);
        assert_eq!(
            p0["workflow"]["primary_action_hint"],
            "请选择左侧的方向卡片"
        );

        // 2. Confirm direction -> advance through import_photos -> conversion -> preview.
        req["migration_target_confirmed"] = json!(true);
        let p1 = session.handle_request(&req).unwrap();
        assert_eq!(p1["workflow"]["can_advance"], true);
        assert_eq!(
            p1["workflow"]["advance_action"],
            json!({"kind": "go_to_step", "step": "import_photos"})
        );

        let t1 = session
            .handle_request(&json!({
                "op": "workflow-transition",
                "action": "advance",
                "target_confirmed": true,
                "scan_complete": true,
            }))
            .unwrap();
        assert_eq!(t1["step"], "import_photos");

        // Explicit empty selection blocks step 3 & 4 and shows empty-selection hint.
        req["has_explicit_selection"] = json!(true);
        req["selected_ids"] = json!([]);
        let p_empty = session.handle_request(&req).unwrap();
        assert_eq!(p_empty["workflow"]["can_advance"], false);
        assert_eq!(
            p_empty["workflow"]["visitable_steps"],
            json!(["direction", "import_photos"])
        );
        assert_eq!(
            p_empty["workflow"]["primary_action_hint"],
            "已选 0 张，请重新勾选照片"
        );

        // Clear explicit selection and jump to preview without output chosen -> ChooseOutput.
        req["has_explicit_selection"] = json!(false);
        req["workspace_step"] = json!("preview");
        let p_preview = session.handle_request(&req).unwrap();
        assert_eq!(p_preview["workflow"]["can_advance"], true);
        assert_eq!(
            p_preview["workflow"]["advance_action"],
            json!({"kind": "choose_output"})
        );
        assert_eq!(
            p_preview["workflow"]["primary_action_title"],
            "选择输出位置…"
        );

        // Choose output -> ApproveAndStart for 1 ready photo.
        req["output_is_chosen"] = json!(true);
        let p_ready = session.handle_request(&req).unwrap();
        assert_eq!(
            p_ready["workflow"]["advance_action"],
            json!({"kind": "approve_and_start"})
        );
        assert_eq!(p_ready["workflow"]["primary_action_title"], "开始执行 1 张");
        assert_eq!(p_ready["workflow"]["can_shortcut_start"], true);

        // Start execution -> Results, frozen execution keeps preview/conversion visitable.
        let t_run = session
            .handle_request(&json!({
                "op": "workflow-transition",
                "action": "run_started",
                "target_confirmed": true,
                "execution_active": true,
                "is_busy": true,
            }))
            .unwrap();
        assert_eq!(t_run["step"], "results");
        assert_eq!(t_run["furthest_step"], "results");
        assert_eq!(t_run["workflow"]["primary_action"]["is_stop"], true);
        assert_eq!(
            t_run["workflow"]["visitable_steps"],
            json!([
                "direction",
                "import_photos",
                "conversion",
                "preview",
                "results"
            ])
        );

        // After run finishes with results, explicit empty selection makes `back` skip 4 & 3 to import_photos.
        let t_back = session
            .handle_request(&json!({
                "op": "workflow-transition",
                "action": "back",
                "target_confirmed": true,
                "scan_complete": true,
                "explicit_empty": true,
                "has_results": true,
            }))
            .unwrap();
        assert_eq!(t_back["step"], "import_photos");

        // Direction change from preview drops furthest back to import_photos.
        let t_dir = session
            .handle_request(&json!({
                "op": "workflow-transition",
                "action": "direction_changed",
                "workspace_step": "preview",
                "furthest_step": "results",
                "target_confirmed": true,
            }))
            .unwrap();
        assert_eq!(t_dir["step"], "import_photos");
        assert_eq!(t_dir["furthest_step"], "import_photos");
    }

    #[test]
    fn session_append_items_and_update_item_results_emit_minimal_delta() {
        let session = WorkspaceSession::new();
        let make_item = |i: usize| {
            json!({
                "id": format!("/photos/p{i}.jpg"),
                "name": format!("p{i}.jpg"),
                "relative": format!("p{i}.jpg"),
                "manufacturer": "Google",
                "detail": "ok",
                "hdr": "SDR",
                "motion": true,
                "static": false,
                "allows_static_hdr": true,
                "cover": "0.400000 秒",
                "extension": "jpg",
                "has_origin": false,
                "original_stem": format!("p{i}"),
            })
        };

        // Initial sync with 2 items, then incrementally append 2 more items.
        session
            .handle_request(&json!({
                "op": "sync_items",
                "items": [make_item(0), make_item(1)],
                "burst_groups": [],
            }))
            .unwrap();
        let appended = session
            .handle_request(&json!({
                "op": "append_items",
                "items": [make_item(2), make_item(3)],
            }))
            .unwrap();
        assert_eq!(appended["items_count"], 4);

        let base_plan_req = json!({
            "op": "plan",
            "diff_items": true,
            "settings": { "direction": "to-apple", "destination": "folder", "output_confirmed": true },
            "selected_ids": [],
            "has_explicit_selection": false,
            "queue_scope": "ready",
            "scan_complete": true,
            "migration_target_confirmed": true,
        });
        let full = session.handle_request(&base_plan_req).unwrap();
        assert_eq!(full["items"].as_array().unwrap().len(), 4);

        // Update only item 1's result_state in-place; next delta plan must return ONLY index 1.
        let upd = session
            .handle_request(&json!({
                "op": "update_item_results",
                "updates": [
                    { "index": 1, "result_state": "converted", "detail": "已转换" }
                ]
            }))
            .unwrap();
        assert_eq!(upd["updated"], 1);

        let delta = session.handle_request(&base_plan_req).unwrap();
        assert_eq!(delta["items_mode"], "delta");
        let changed = delta["changed_items"].as_array().unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0]["index"], 1);
        assert_eq!(changed[0]["category"], "converted");

        // Reset item results in-place; delta plan restores index 1 back to ready.
        session
            .handle_request(&json!({
                "op": "update_item_results",
                "reset": true,
                "indices": [1]
            }))
            .unwrap();
        let reset_delta = session.handle_request(&base_plan_req).unwrap();
        assert_eq!(reset_delta["items_mode"], "delta");
        let reset_changed = reset_delta["changed_items"].as_array().unwrap();
        assert_eq!(reset_changed.len(), 1);
        assert_eq!(reset_changed[0]["index"], 1);
        assert_eq!(reset_changed[0]["category"], "ready");
    }
}
