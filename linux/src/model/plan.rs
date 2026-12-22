//! This run's plan, backed directly by `momentstays_core::engine::workspace_state`
//! (`WorkspaceSession`) so GNOME and macOS share one state machine, blocking
//! rules, burst planning, time-repair previews, and readiness decisions.

use super::claims::N_;
use super::queue::{PhotoItem, PhotoState, Queue};
use super::settings::{Direction, ExportSettings, Unconverted};
use crate::engine::{self, WorkspaceEngine};
use crate::i18n::{core_field, core_field_opt, gettext};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

/// One member of a `burst-plan` group from the core.
#[derive(Clone, Debug, PartialEq)]
pub struct BurstMember {
    pub source: String,
    pub index: Option<u64>,
    pub source_cover: bool,
    pub version: String,
}

/// One `burst-plan` group from the core (macOS `BurstGroup`).
#[derive(Clone, Debug, PartialEq)]
pub struct BurstGroup {
    pub raw: Value,
    pub id: String,
    pub label: String,
    pub signature: String,
    pub supported: bool,
    pub ordered: bool,
    pub has_gaps: bool,
    pub reason_raw: String,
    #[allow(dead_code)]
    pub reason: String,
    pub members: Vec<BurstMember>,
    /// Source cover the core found (one original COVER), if any.
    pub representative: Option<String>,
}

impl BurstGroup {
    pub fn from_json(v: &Value) -> Option<BurstGroup> {
        let members = v["members"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        Some(BurstMember {
                            source: m["source"].as_str()?.to_string(),
                            index: m["index"].as_u64(),
                            source_cover: m["source_cover"] == true,
                            version: m["version"].as_str().unwrap_or("").to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(BurstGroup {
            raw: v.clone(),
            id: v["id"].as_str()?.to_string(),
            label: core_field(v, "label"),
            signature: v["signature"].as_str().unwrap_or("").to_string(),
            supported: v["supported"] == true,
            ordered: v["ordered"] != false,
            has_gaps: v["has_gaps"] == true,
            reason_raw: v["reason"].as_str().unwrap_or("").to_string(),
            reason: core_field(v, "reason"),
            members,
            representative: v["representative"].as_str().map(str::to_string),
        })
    }

    pub fn workspace_json(&self) -> Value {
        json!({
            "id": self.id,
            "signature": self.signature,
            "representative": self.representative,
            "supported": self.supported,
            "ordered": self.ordered,
            "reason": self.reason_raw,
            "members": self.members.iter().map(|m| json!({"source": m.source})).collect::<Vec<_>>(),
        })
    }

    pub fn member_ids(&self) -> Vec<String> {
        self.members.iter().map(|m| m.source.clone()).collect()
    }
}

/// The user's choice for a burst group (macOS `BurstChoice`).
#[derive(Clone, Debug, PartialEq)]
pub struct BurstChoice {
    pub signature: String,
    pub representative: Option<String>,
    pub independent: bool,
}

impl BurstChoice {
    pub fn from_json(raw: &Value, fallback: &BurstGroup) -> BurstChoice {
        if let Some(sig) = raw["signature"].as_str() {
            return BurstChoice {
                signature: sig.to_string(),
                representative: raw["representative"].as_str().map(str::to_string),
                independent: raw["independent"] == true,
            };
        }
        BurstChoice {
            signature: fallback.signature.clone(),
            representative: fallback.representative.clone(),
            independent: false,
        }
    }

    pub fn json(&self) -> Value {
        json!({
            "signature": self.signature,
            "representative": self.representative,
            "independent": self.independent,
        })
    }
}

/// Where the preview puts a photo (macOS `previewBucket`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bucket {
    Ready,
    Risk,
    NotConverted,
}

impl Bucket {
    pub fn heading(self) -> &'static str {
        match self {
            Bucket::Ready => N_("Expected to Run"),
            Bucket::Risk => N_("May Fail / Partly Executable"),
            Bucket::NotConverted => N_("Will Not Convert"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct PlannedItem {
    #[allow(dead_code)]
    pub static_hdr: bool,
    #[allow(dead_code)]
    pub convertible: bool,
    pub category: PhotoState,
    pub display_state: PhotoState,
    #[allow(dead_code)]
    pub blocking_reason: Option<String>,
    #[allow(dead_code)]
    pub is_time_repair_candidate: bool,
    pub is_ready: bool,
    pub preview_risk: bool,
    pub anticipated_status: String,
    pub expected_resources: String,
    pub anticipated_time: Option<String>,
    pub plan_summary: String,
}

impl PlannedItem {
    fn from_json(v: &Value) -> Self {
        Self {
            static_hdr: v["static_hdr"] == true,
            convertible: v["convertible"] == true,
            category: v["category"]
                .as_str()
                .and_then(PhotoState::from_code)
                .unwrap_or(PhotoState::Inspect),
            display_state: v["display_state"]
                .as_str()
                .and_then(PhotoState::from_code)
                .unwrap_or(PhotoState::Inspect),
            blocking_reason: core_field_opt(v, "blocking_reason"),
            is_time_repair_candidate: v["is_time_repair_candidate"] == true,
            is_ready: v["is_migration_ready"] == true,
            preview_risk: v["preview_risk"] == true,
            anticipated_status: core_field(v, "anticipated_status"),
            expected_resources: core_field(v, "expected_resources"),
            anticipated_time: core_field_opt(v, "anticipated_time"),
            plan_summary: core_field(v, "plan_summary"),
        }
    }

    pub fn bucket(&self) -> Bucket {
        if !self.is_ready {
            Bucket::NotConverted
        } else if self.preview_risk {
            Bucket::Risk
        } else {
            Bucket::Ready
        }
    }
}

#[derive(Clone, Debug)]
pub struct PlannedBurst {
    pub selected_count: usize,
    pub choice: BurstChoice,
    pub blocking_reason: Option<String>,
}

/// Inputs passed to [`WorkspacePlan::refresh`].
pub struct PlanInputs<'a> {
    pub queue: &'a Queue,
    pub settings: &'a ExportSettings,
    pub groups: &'a [BurstGroup],
    pub groups_revision: u64,
    pub unconverted: Unconverted,
    pub unconverted_output_set: bool,
    pub target_confirmed: bool,
    pub scan_complete: bool,
    pub is_busy: bool,
    pub output_chosen: bool,
    pub default_time_zone: &'a str,
}

/// Stateful cache holding the latest derived plan from `WorkspaceSession`.
pub struct WorkspacePlan {
    engine: WorkspaceEngine,
    synced_key: Option<(u64, u64)>,
    items_by_id: HashMap<String, PlannedItem>,
    bursts_by_id: HashMap<String, PlannedBurst>,
    selected_burst_indices: Vec<usize>,
    scope_indices: Vec<usize>,
    ready_indices: Vec<usize>,
    unconverted_indices: Vec<usize>,
    visible_all_indices: Vec<usize>,
    pub hidden_selection_count: usize,
    pub motion_count: usize,
    pub issue_count: usize,
    pub available_live: bool,
    pub available_burst: bool,
    pub available_honor_ehdr: bool,
    pub available_hdr: bool,
    pub available_time: bool,
    pub available_metadata_time: bool,
    pub is_time_only_workspace: bool,
    pub can_review_migration: bool,
    pub can_approve_migration: bool,
}

impl Default for WorkspacePlan {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspacePlan {
    pub fn new() -> Self {
        Self {
            engine: WorkspaceEngine::new(),
            synced_key: None,
            items_by_id: HashMap::new(),
            bursts_by_id: HashMap::new(),
            selected_burst_indices: Vec::new(),
            scope_indices: Vec::new(),
            ready_indices: Vec::new(),
            unconverted_indices: Vec::new(),
            visible_all_indices: Vec::new(),
            hidden_selection_count: 0,
            motion_count: 0,
            issue_count: 0,
            available_live: false,
            available_burst: false,
            available_honor_ehdr: false,
            available_hdr: false,
            available_time: false,
            available_metadata_time: false,
            is_time_only_workspace: false,
            can_review_migration: false,
            can_approve_migration: false,
        }
    }

    pub fn refresh(&mut self, input: PlanInputs<'_>) {
        let items = input.queue.items();
        let sync_key = (input.queue.revision, input.groups_revision);
        if self.synced_key != Some(sync_key) {
            let items_json: Vec<Value> = items.iter().map(PhotoItem::workspace_item_json).collect();
            let groups_json: Vec<Value> = input
                .groups
                .iter()
                .map(BurstGroup::workspace_json)
                .collect();
            if self
                .engine
                .call(&json!({
                    "op": "sync_items",
                    "items": items_json,
                    "burst_groups": groups_json,
                }))
                .is_err()
            {
                return;
            }
            self.synced_key = Some(sync_key);
            self.items_by_id.clear();
        }

        let custom_cover_ids: Vec<String> = if input.settings.direction == Direction::ToApple
            && !input.settings.cover_selections.is_empty()
        {
            items
                .iter()
                .filter(|it| input.settings.cover_selections.contains_key(&it.id))
                .map(|it| it.id.clone())
                .collect()
        } else {
            Vec::new()
        };
        let manual_cover_ids: Vec<String> = input.settings.manual_covers.keys().cloned().collect();
        let manual_midpoint_ids: Vec<String> = input
            .settings
            .manual_midpoints
            .iter()
            .filter(|&(_, v)| *v)
            .map(|(k, _)| k.clone())
            .collect();
        let feature_filters: Vec<&str> = input
            .queue
            .tab
            .features
            .iter()
            .map(|f| f.engine())
            .collect();
        let mut req = json!({
            "op": "plan",
            "diff_items": true,
            "settings": input.settings.workspace_settings_json(input.output_chosen),
            "burst_choices": input.settings.burst_choices,
            "manual_cover_ids": manual_cover_ids,
            "custom_cover_ids": custom_cover_ids,
            "manual_midpoint_ids": manual_midpoint_ids,
            "selected_ids": input.queue.selected_ids(),
            "has_explicit_selection": input.queue.has_explicit_selection(),
            "queue_scope": "all",
            "feature_filters": feature_filters,
            "search": input.queue.search(),
            "unconverted_export": input.unconverted.engine(),
            "unconverted_output_set": input.unconverted_output_set,
            "migration_target_confirmed": input.target_confirmed,
            "scan_complete": input.scan_complete,
            "is_busy": input.is_busy,
            "sharing": false,
            "output_is_chosen": input.output_chosen,
            "manual_plan_active": false,
            "manual_preparation": false,
            "manual_prompt_presented": false,
            "default_time_zone": input.default_time_zone,
        });
        if let Some(src) = input.queue.source() {
            req["source_filter"] = json!(src.to_string_lossy());
        }
        let Ok(reply) = self.engine.call(&req) else {
            return;
        };

        if reply["items_mode"].as_str() == Some("delta") {
            if let Some(changed) = reply["changed_items"].as_array() {
                for r in changed {
                    if let Some(idx) = r["index"].as_u64().map(|i| i as usize) {
                        if let Some(item) = items.get(idx) {
                            self.items_by_id
                                .insert(item.id.clone(), PlannedItem::from_json(r));
                        }
                    }
                }
            }
        } else if let Some(raw_items) = reply["items"].as_array() {
            self.items_by_id.clear();
            for (item, r) in items.iter().zip(raw_items) {
                self.items_by_id
                    .insert(item.id.clone(), PlannedItem::from_json(r));
            }
        }

        self.bursts_by_id.clear();
        if let Some(raw_bursts) = reply["bursts"].as_array() {
            for (g, r) in input.groups.iter().zip(raw_bursts) {
                self.bursts_by_id.insert(
                    g.id.clone(),
                    PlannedBurst {
                        selected_count: r["selected_count"].as_u64().unwrap_or(0) as usize,
                        choice: BurstChoice::from_json(&r["choice"], g),
                        blocking_reason: core_field_opt(r, "blocking_reason"),
                    },
                );
            }
        }

        let idx_vec = |key: &str| -> Vec<usize> {
            reply[key]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_u64().map(|i| i as usize))
                        .collect()
                })
                .unwrap_or_default()
        };
        self.selected_burst_indices = idx_vec("selected_burst_indices");
        self.scope_indices = idx_vec("migration_scope_indices");
        self.ready_indices = idx_vec("migration_ready_indices");
        self.unconverted_indices = idx_vec("migration_unconverted_indices");
        self.visible_all_indices = reply["visible_indices"]["all"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_u64().map(|i| i as usize))
                    .collect()
            })
            .unwrap_or_default();
        self.hidden_selection_count =
            reply["hidden_selection_count"].as_u64().unwrap_or(0) as usize;
        self.motion_count = reply["motion_count"].as_u64().unwrap_or(0) as usize;
        self.issue_count = reply["issue_count"].as_u64().unwrap_or(0) as usize;
        self.available_live = reply["available_live"] == true;
        self.available_burst = reply["available_burst"] == true;
        self.available_honor_ehdr = reply["available_honor_ehdr"] == true;
        self.available_hdr = reply["available_hdr"] == true;
        self.available_time = reply["available_time"] == true;
        self.available_metadata_time = reply["available_metadata_time"] == true;
        self.is_time_only_workspace = reply["is_time_only_workspace"] == true;
        self.can_review_migration = reply["can_review_migration"] == true;
        self.can_approve_migration = reply["can_approve_migration"] == true;
    }

    pub fn item(&self, id: &str) -> Option<&PlannedItem> {
        self.items_by_id.get(id)
    }

    pub fn burst(&self, id: &str) -> Option<&PlannedBurst> {
        self.bursts_by_id.get(id)
    }

    #[cfg(test)]
    pub fn is_ready(&self, id: &str) -> bool {
        self.items_by_id.get(id).is_some_and(|p| p.is_ready)
    }

    pub fn category(&self, id: &str) -> PhotoState {
        self.items_by_id
            .get(id)
            .map_or(PhotoState::Inspect, |p| p.category)
    }

    pub fn display_state(&self, id: &str) -> PhotoState {
        self.items_by_id
            .get(id)
            .map_or(PhotoState::Inspect, |p| p.display_state)
    }

    pub fn bucket(&self, id: &str) -> Bucket {
        self.items_by_id
            .get(id)
            .map_or(Bucket::NotConverted, PlannedItem::bucket)
    }

    pub fn scope_indices(&self) -> &[usize] {
        &self.scope_indices
    }

    pub fn ready_indices(&self) -> &[usize] {
        &self.ready_indices
    }

    pub fn unconverted_indices(&self) -> &[usize] {
        &self.unconverted_indices
    }

    pub fn selected_burst_groups<'a>(&self, groups: &'a [BurstGroup]) -> Vec<&'a BurstGroup> {
        self.selected_burst_indices
            .iter()
            .filter_map(|&i| groups.get(i))
            .collect()
    }

    pub fn burst_choices(&self, groups: &[BurstGroup]) -> BTreeMap<String, Value> {
        self.selected_burst_groups(groups)
            .into_iter()
            .map(|g| {
                let choice = self.bursts_by_id.get(&g.id).map_or_else(
                    || BurstChoice {
                        signature: g.signature.clone(),
                        representative: g.representative.clone(),
                        independent: false,
                    },
                    |b| b.choice.clone(),
                );
                (g.id.clone(), choice.json())
            })
            .collect()
    }
}

pub fn burst_choice_update(
    group: &BurstGroup,
    groups: &[BurstGroup],
    choices: &BTreeMap<String, Value>,
    representative: Option<&str>,
    independent: Option<bool>,
) -> Option<BurstChoice> {
    let mut req = json!({
        "op": "burst-choice-update",
        "group": group.workspace_json(),
        "burst_groups": groups.iter().map(BurstGroup::workspace_json).collect::<Vec<_>>(),
        "burst_choices": choices,
    });
    if let Some(rep) = representative {
        req["representative"] = json!(rep);
    }
    if let Some(ind) = independent {
        req["independent"] = json!(ind);
    }
    let reply = engine::workspace_call(&req).ok()?;
    if reply["updated"] != true {
        return None;
    }
    Some(BurstChoice::from_json(&reply["choice"], group))
}

pub fn prune_burst_choices(
    groups: &[BurstGroup],
    choices: &BTreeMap<String, Value>,
) -> BTreeMap<String, Value> {
    let Ok(reply) = engine::workspace_call(&json!({
        "op": "burst-choices-prune",
        "burst_groups": groups.iter().map(BurstGroup::workspace_json).collect::<Vec<_>>(),
        "burst_choices": choices,
    })) else {
        return BTreeMap::new();
    };
    reply["burst_choices"]
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

pub fn launch_validate(target_ids: &[String], changed_ids: &[String]) -> Result<(), String> {
    let reply = engine::workspace_call(&json!({
        "op": "launch-validate",
        "target_ids": target_ids,
        "changed_ids": changed_ids,
    }))?;
    if reply["allowed"] == true {
        Ok(())
    } else {
        Err(core_field(&reply, "notice"))
    }
}

/// Linux-accurate local-file import scope description (omits Apple Photos library).
pub fn import_scope_description(direction: Direction) -> String {
    match direction {
        Direction::ToApple => gettext("Local JPEG/HEIC motion photos, supported HDR, and bursts. Ordinary stills can be processed for dates only or exported unchanged in the next step."),
        Direction::ToAndroid => gettext("Import complete Apple Live Photos (image and adjacent MOV). Static HDR follows the supported processing path."),
        Direction::AndroidToAndroid => gettext("Verified Google Motion Photo JPEG → HONOR only, from local files. HEIC is unsupported."),
        Direction::HonorToGoogle => gettext("Recognized HONOR Motion Photo JPEG → Google only, from local files. HEIC is unsupported."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::queue::Queue;

    fn rows() -> Vec<Value> {
        vec![
            json!({"source":"/p/live.jpg","relative":"live.jpg","motion":true,"hdr":"SDR","static":false}),
            json!({"source":"/p/hdr.jpg","relative":"hdr.jpg","motion":false,"hdr":"Ultra HDR","hdr_kind":"ultra_hdr","static":true}),
            json!({"source":"/p/honor.jpg","relative":"honor.jpg","motion":false,"hdr":"荣耀私有 HDR","hdr_kind":"honor_private","static":true,"private_hdr_supported":true}),
            json!({"source":"/p/still.jpg","relative":"still.jpg","motion":false,"hdr":"SDR","static":true,"capture_time_missing":true,"filename_time":true}),
            json!({"source":"/p/b1.jpg","relative":"b1.jpg","motion":false,"hdr":"SDR","static":true,"burst":{"supported":true,"group_id":"g","index":1}}),
            json!({"source":"/p/b2.jpg","relative":"b2.jpg","motion":false,"hdr":"SDR","static":true,"burst":{"supported":true,"group_id":"g","index":2}}),
        ]
    }

    fn group() -> BurstGroup {
        BurstGroup {
            raw: json!({"id":"g"}),
            id: "g".into(),
            label: "g".into(),
            signature: "sig".into(),
            supported: true,
            ordered: true,
            has_gaps: false,
            reason_raw: String::new(),
            reason: String::new(),
            members: vec![
                BurstMember {
                    source: "/p/b1.jpg".into(),
                    index: Some(1),
                    source_cover: true,
                    version: String::new(),
                },
                BurstMember {
                    source: "/p/b2.jpg".into(),
                    index: Some(2),
                    source_cover: false,
                    version: String::new(),
                },
            ],
            representative: None,
        }
    }

    fn queue() -> Queue {
        let mut q = Queue::default();
        q.replace(rows(), Direction::ToApple, false);
        q
    }

    #[test]
    fn default_plan_runs_live_only_and_separates_honor_ehdr() {
        let q = queue();
        let s = ExportSettings::default();
        let groups = [group()];
        let mut p = WorkspacePlan::new();
        p.refresh(PlanInputs {
            queue: &q,
            settings: &s,
            groups: &groups,
            groups_revision: 1,
            unconverted: Unconverted::None,
            unconverted_output_set: false,
            target_confirmed: true,
            scan_complete: true,
            is_busy: false,
            output_chosen: true,
            default_time_zone: "UTC",
        });
        assert_eq!(p.ready_indices(), &[0]);
        assert_eq!(p.unconverted_indices().len(), 5);
        assert!(p.available_live);
        assert!(p.available_burst);
        assert!(p.available_honor_ehdr);
        assert!(p.available_hdr);
        assert!(p.available_time);
        assert!(p.burst("g").unwrap().blocking_reason.is_some());
    }

    #[test]
    fn honor_ehdr_switch_is_independent_of_legacy_hdr() {
        let q = queue();
        let groups = [group()];
        let mut s = ExportSettings {
            legacy_hdr: true,
            honor_ehdr: false,
            ..Default::default()
        };
        let mut p = WorkspacePlan::new();
        let run = |plan: &mut WorkspacePlan, settings: &ExportSettings| {
            plan.refresh(PlanInputs {
                queue: &q,
                settings,
                groups: &groups,
                groups_revision: 1,
                unconverted: Unconverted::SameLocation,
                unconverted_output_set: false,
                target_confirmed: true,
                scan_complete: true,
                is_busy: false,
                output_chosen: true,
                default_time_zone: "UTC",
            });
        };
        run(&mut p, &s);
        // Ultra HDR ready, Honor EHDR still blocked.
        assert!(p.is_ready("/p/hdr.jpg"));
        assert!(!p.is_ready("/p/honor.jpg"));

        // Flip Honor EHDR on independently.
        s.honor_ehdr = true;
        s.legacy_hdr = false;
        run(&mut p, &s);
        assert!(!p.is_ready("/p/hdr.jpg"));
        assert!(p.is_ready("/p/honor.jpg"));
        assert_eq!(p.bucket("/p/honor.jpg"), Bucket::Risk);
    }

    #[test]
    fn burst_choice_update_and_launch_validate() {
        let g = group();
        let groups = [g.clone()];
        let updated = burst_choice_update(&g, &groups, &BTreeMap::new(), Some("/p/b1.jpg"), None)
            .expect("updated");
        assert_eq!(updated.representative.as_deref(), Some("/p/b1.jpg"));
        assert!(launch_validate(&["/a".into()], &["/b".into()]).is_ok());
        assert!(launch_validate(&["/a".into()], &["/a".into()]).is_err());
        assert!(launch_validate(&[], &[]).is_err());
    }
}
