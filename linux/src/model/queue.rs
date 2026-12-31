//! The photo queue: scan rows from the core, classified for the browser,
//! with this run's selection (macOS `selectedIDs` / `hasExplicitSelection`,
//! transitioned via `momentstays_core::engine::workspace_state`), the feature
//! tabs, the source filter and search.

use super::claims::N_;
use super::settings::Direction;
use crate::engine;
use crate::i18n::{core_field, core_field_opt};
use momentstays_core::engine::decisions::filename_time;
use momentstays_core::engine::decisions::hdr_kind::HdrKind;
use momentstays_core::engine::scanrow::SourceVersion;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Full per-photo state matching macOS `PhotoState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PhotoState {
    Ready,
    Manual,
    Inspect,
    Converted,
    Resumed,
    Copied,
    Skipped,
    Failed,
    Static,
}

impl PhotoState {
    pub fn from_code(s: &str) -> Option<PhotoState> {
        match s {
            "ready" => Some(PhotoState::Ready),
            "manual" => Some(PhotoState::Manual),
            "inspect" => Some(PhotoState::Inspect),
            "converted" => Some(PhotoState::Converted),
            "resumed" => Some(PhotoState::Resumed),
            "copied" => Some(PhotoState::Copied),
            "skipped" => Some(PhotoState::Skipped),
            "failed" => Some(PhotoState::Failed),
            "static" => Some(PhotoState::Static),
            _ => None,
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            PhotoState::Manual => N_("Manual"),
            PhotoState::Ready => N_("Pending"),
            PhotoState::Inspect => N_("Needs Check"),
            PhotoState::Converted => N_("Converted"),
            PhotoState::Resumed => N_("Existing Result"),
            PhotoState::Copied => N_("Unchanged export"),
            PhotoState::Skipped => N_("Skipped"),
            PhotoState::Static => N_("Still Photo"),
            PhotoState::Failed => N_("Failed"),
        }
    }
    pub fn symbol(self) -> &'static str {
        match self {
            PhotoState::Manual => "hand-symbolic",
            PhotoState::Ready => "media-record-symbolic",
            PhotoState::Inspect => "dialog-warning-symbolic",
            PhotoState::Converted => "object-select-symbolic",
            PhotoState::Resumed => "checkbox-checked-symbolic",
            PhotoState::Copied => "edit-copy-symbolic",
            PhotoState::Skipped => "action-unavailable-symbolic",
            PhotoState::Static => "image-x-generic-symbolic",
            PhotoState::Failed => "dialog-error-symbolic",
        }
    }
}

/// What a photo is for the current direction, from the core's scan facts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    /// Motion Photo (towards Apple) or Live Photo pair (towards Android).
    Live,
    /// Static HDR still.
    Hdr,
    /// Member of a supported burst group.
    Burst,
    /// Recognized but not convertible here, or not recognized.
    Attention,
}

/// Feature tabs and the results step's Filter menu (macOS
/// `MigrationPhotoFeature`). Filtering never changes the run's scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Feature {
    Live,
    Hdr,
    Burst,
    MissingTime,
}

impl Feature {
    pub const ALL: [Feature; 4] = [
        Feature::Live,
        Feature::Hdr,
        Feature::Burst,
        Feature::MissingTime,
    ];
    pub fn engine(self) -> &'static str {
        match self {
            Feature::Live => "live",
            Feature::Hdr => "hdr",
            Feature::Burst => "burst",
            Feature::MissingTime => "missingTime",
        }
    }
    pub fn includes(self, item: &PhotoItem) -> bool {
        match self {
            Feature::Live => item.is_motion,
            Feature::Hdr => {
                item.hdr_raw.to_lowercase().contains("hdr")
                    || item.hdr.to_lowercase().contains("hdr")
            }
            Feature::Burst => item.burst.is_some(),
            Feature::MissingTime => item.capture_time_missing == Some(true),
        }
    }
}

#[derive(Clone, Debug)]
pub struct BurstFacts {
    /// Original frame index within the group.
    pub index: Option<u64>,
    pub supported: bool,
    pub reason_raw: String,
    #[allow(dead_code)]
    pub reason: String,
}

pub const MANUAL_COVER_LABEL: &str = "未确定（需选帧）";

#[derive(Clone, Debug)]
pub struct PhotoItem {
    /// The full scan row (passed back to the core unchanged).
    pub row: Value,
    pub source: PathBuf,
    pub id: String,
    pub name: String,
    pub relative: String,
    pub version: Option<SourceVersion>,
    #[allow(dead_code)]
    pub category: Category,
    pub is_motion: bool,
    pub is_static_hdr: bool,
    pub confirmed_static: bool,
    pub allows_static_hdr: bool,
    pub hdr_raw: String,
    pub hdr: String,
    pub hdr_kind: Option<String>,
    pub cover_raw: String,
    pub cover: String,
    pub requires_manual_frame: bool,
    pub manufacturer_raw: String,
    pub manufacturer: String,
    pub manufacturer_detail: String,
    pub detail_raw: String,
    pub detail: String,
    pub burst: Option<BurstFacts>,
    /// No capture date in the still's metadata (`None`: not checked).
    pub capture_time_missing: Option<bool>,
    /// A date or Unix time can be read from the file name.
    #[allow(dead_code)]
    pub filename_time: bool,
    /// HONOR private HDR preflight (`None`: not that kind of HDR).
    pub private_hdr_supported: Option<bool>,
    pub private_hdr_reason_raw: String,
    #[allow(dead_code)]
    pub private_hdr_reason: String,
    /// Shared scan-time HD cover-candidate availability (`None` for legacy/unpopulated rows).
    pub has_cover_candidates: Option<bool>,
    // Per-run results (populated in-place without dropping scan facts).
    pub result_state: Option<ResultState>,
    pub result_detail: Option<String>,
    pub result_output: Option<PathBuf>,
    pub original_delivery: Option<String>,
    pub original_export_state: Option<ResultState>,
    pub original_export_output: Option<PathBuf>,
}

fn text(row: &Value, key: &str) -> String {
    row[key].as_str().unwrap_or("").to_string()
}

fn parse_version(v: &Value) -> Option<SourceVersion> {
    let ver = v.get("version")?;
    Some(SourceVersion {
        device: ver["device"].as_u64()?,
        inode: ver["inode"].as_u64()?,
        size: ver["size"].as_u64()?,
        modified_ns: ver["modified_ns"].as_str()?.parse().ok()?,
        changed_ns: ver["changed_ns"].as_str()?.parse().ok()?,
    })
}

pub fn format_manual_signature(v: SourceVersion) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        v.device, v.inode, v.size, v.modified_ns, v.changed_ns
    )
}

fn hdr_kind(row: &Value) -> HdrKind {
    row["hdr_kind"]
        .as_str()
        .and_then(HdrKind::from_code)
        .unwrap_or_else(|| HdrKind::from_label(row["hdr"].as_str().unwrap_or("")))
}

/// Classify one scan row for `direction`.
pub fn classify(row: &Value, direction: Direction) -> Category {
    if row["burst"].is_object() {
        return if direction.supports_burst() && row["burst"]["supported"] == true {
            Category::Burst
        } else {
            Category::Attention
        };
    }
    if row["motion"] == true {
        return Category::Live;
    }
    if row["static"] == true && hdr_kind(row).is_static_hdr() {
        return Category::Hdr;
    }
    Category::Attention
}

impl PhotoItem {
    pub fn from_row(row: Value, direction: Direction) -> Option<PhotoItem> {
        let source = PathBuf::from(row["source"].as_str()?);
        let id = source.to_string_lossy().into_owned();
        let name = source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let category = classify(&row, direction);
        let burst = row["burst"].as_object().map(|_| {
            let b = &row["burst"];
            BurstFacts {
                index: b["index"].as_u64(),
                supported: b["supported"] == true,
                reason_raw: text(b, "reason"),
                reason: core_field(b, "reason"),
            }
        });
        let hdr_raw = text(&row, "hdr");
        let hdr = core_field(&row, "hdr");
        let is_static_hdr = row["static"] == true && hdr_kind(&row).is_static_hdr();
        let allows_static_hdr = hdr_raw != "OPPO UHDR（实验）" || direction == Direction::ToApple;
        let cover_raw = text(&row, "cover");
        let requires_manual_frame = cover_raw == MANUAL_COVER_LABEL;
        let filename_time = row["filename_time"].as_bool().unwrap_or_else(|| {
            source
                .file_name()
                .map(|n| filename_time::infer(&n.to_string_lossy()).is_some())
                .unwrap_or(false)
        });
        let version = parse_version(&row);
        Some(PhotoItem {
            relative: text(&row, "relative"),
            hdr_kind: row["hdr_kind"].as_str().map(str::to_string),
            cover: core_field(&row, "cover"),
            cover_raw,
            requires_manual_frame,
            manufacturer_raw: text(&row, "manufacturer"),
            manufacturer: core_field(&row, "manufacturer"),
            manufacturer_detail: core_field(&row, "manufacturer_detail"),
            detail_raw: text(&row, "detail"),
            detail: core_field(&row, "detail"),
            is_motion: row["motion"] == true,
            confirmed_static: row["static"] == true,
            allows_static_hdr,
            is_static_hdr,
            capture_time_missing: row["capture_time_missing"].as_bool(),
            filename_time,
            private_hdr_supported: row["private_hdr_supported"].as_bool(),
            private_hdr_reason_raw: text(&row, "private_hdr_reason"),
            private_hdr_reason: core_field(&row, "private_hdr_reason"),
            has_cover_candidates: row["has_cover_candidates"].as_bool(),
            result_state: None,
            result_detail: None,
            result_output: None,
            original_delivery: None,
            original_export_state: None,
            original_export_output: None,
            source,
            id,
            name,
            version,
            category,
            hdr_raw,
            hdr,
            burst,
            row,
        })
    }

    pub fn manual_signature(&self) -> String {
        self.version
            .map(format_manual_signature)
            .unwrap_or_default()
    }

    pub fn original_stem(&self) -> String {
        self.source
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Build the item JSON expected by `workspace_state` `sync_items`.
    pub fn workspace_item_json(&self) -> Value {
        let ext = self
            .source
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let mut v = json!({
            "id": self.id,
            "name": self.name,
            "relative": self.relative,
            "manufacturer": self.manufacturer_raw,
            "detail": self.detail_raw,
            "hdr": self.hdr_raw,
            "motion": self.is_motion,
            "static": self.confirmed_static,
            "allows_static_hdr": self.allows_static_hdr,
            "cover": self.cover_raw,
            "extension": ext,
            "has_origin": false,
            "original_stem": self.original_stem(),
        });
        if let Some(kind) = &self.hdr_kind {
            v["hdr_kind"] = json!(kind);
        }
        if let Some(b) = &self.burst {
            v["burst"] = json!({"supported": b.supported, "reason": b.reason_raw});
        }
        if let Some(missing) = self.capture_time_missing {
            v["capture_time_missing"] = json!(missing);
        }
        if let Some(supported) = self.private_hdr_supported {
            v["private_hdr_supported"] = json!(supported);
        }
        if !self.private_hdr_reason_raw.is_empty() {
            v["private_hdr_reason"] = json!(self.private_hdr_reason_raw);
        }
        if let Some(st) = self.result_state {
            v["result_state"] = json!(st.code());
        }
        v
    }

    fn matches(&self, needle: &str) -> bool {
        needle.is_empty()
            || [
                &self.name,
                &self.relative,
                &self.manufacturer,
                &self.manufacturer_raw,
                &self.manufacturer_detail,
            ]
            .iter()
            .any(|field| field.to_lowercase().contains(needle))
    }
}

/// Result states for the results step's tabs (macOS `PhotoState` subset).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResultState {
    Converted,
    Resumed,
    Copied,
    Failed,
    Skipped,
}

impl ResultState {
    pub const ALL: [ResultState; 5] = [
        ResultState::Converted,
        ResultState::Resumed,
        ResultState::Copied,
        ResultState::Failed,
        ResultState::Skipped,
    ];
    pub fn code(self) -> &'static str {
        match self {
            ResultState::Converted => "converted",
            ResultState::Resumed => "resumed",
            ResultState::Copied => "copied",
            ResultState::Failed => "failed",
            ResultState::Skipped => "skipped",
        }
    }
    pub fn from_status(status: &str) -> Option<ResultState> {
        match status {
            "converted" => Some(ResultState::Converted),
            "resumed" => Some(ResultState::Resumed),
            "copied" => Some(ResultState::Copied),
            "failed" => Some(ResultState::Failed),
            "skipped" => Some(ResultState::Skipped),
            _ => None,
        }
    }
}

/// Which items the browser starts from (macOS `baseItems`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Base {
    /// Steps 1–3: every photo.
    #[default]
    All,
    /// Export preview: this run's scope.
    Scope,
    /// Results: the photos of the last run.
    Results,
}

/// What the browser filters by: feature tabs (steps 1–4) or the Filter
/// menu (results), and the results step's state tabs. Filtering never
/// changes the run's scope.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tab {
    /// Photos must have every feature in the set.
    pub features: BTreeSet<Feature>,
    /// Results step only.
    pub result: Option<ResultState>,
}

impl Tab {
    pub fn all() -> Tab {
        Tab::default()
    }
    pub fn feature(f: Feature) -> Tab {
        Tab {
            features: [f].into(),
            result: None,
        }
    }
    pub fn result(state: ResultState) -> Tab {
        Tab {
            features: BTreeSet::new(),
            result: Some(state),
        }
    }
}

#[derive(Default)]
pub struct Queue {
    items: Vec<PhotoItem>,
    pub tab: Tab,
    search: String,
    source: Option<PathBuf>,
    explicit: bool,
    selected: HashSet<String>,
    result_scope: Option<HashSet<String>>,
    /// Bumped whenever `items` or item facts synced into `WorkspaceSession` change.
    pub revision: u64,
}

impl Queue {
    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Replace the rows after a scan, keeping the selection of photos that
    /// are still there, and optionally keeping results whose `SourceVersion` matches.
    pub fn replace(&mut self, rows: Vec<Value>, direction: Direction, preserving_results: bool) {
        let old: HashMap<String, PhotoItem> = if preserving_results {
            self.items.drain(..).map(|it| (it.id.clone(), it)).collect()
        } else {
            HashMap::new()
        };
        self.items = rows
            .into_iter()
            .filter_map(|r| PhotoItem::from_row(r, direction))
            .map(|mut item| {
                if let Some(prev) = old.get(&item.id) {
                    if prev.version.is_some() && prev.version == item.version {
                        item.result_state = prev.result_state;
                        item.result_detail = prev.result_detail.clone();
                        item.result_output = prev.result_output.clone();
                        item.original_delivery = prev.original_delivery.clone();
                        item.original_export_state = prev.original_export_state;
                        item.original_export_output = prev.original_export_output.clone();
                    }
                }
                item
            })
            .collect();
        let present: HashSet<&String> = self.items.iter().map(|i| &i.id).collect();
        self.selected.retain(|p| present.contains(p));
        self.bump();
    }

    /// Clear previous run results when effective settings change.
    pub fn clear_results(&mut self) {
        let mut changed = false;
        for item in &mut self.items {
            if item.result_state.is_some() || item.result_detail.is_some() {
                item.result_state = None;
                item.result_detail = None;
                item.result_output = None;
                changed = true;
            }
        }
        if changed {
            self.bump();
        }
    }

    /// Forget every photo and the selection (sources cleared).
    pub fn clear(&mut self) {
        self.items.clear();
        self.selected.clear();
        self.explicit = false;
        self.result_scope = None;
        self.bump();
    }

    pub fn items(&self) -> &[PhotoItem] {
        &self.items
    }
    pub fn get(&self, index: usize) -> Option<&PhotoItem> {
        self.items.get(index)
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn set_search(&mut self, search: &str) {
        self.search = search.trim().to_lowercase();
    }
    pub fn search(&self) -> &str {
        &self.search
    }
    pub fn set_source(&mut self, source: Option<PathBuf>) {
        self.source = source;
    }
    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    // ---- Selection (delegated to core `selection-transition`) ----------

    pub fn has_explicit_selection(&self) -> bool {
        self.explicit
    }
    pub fn selected_count(&self) -> usize {
        self.selected.len()
    }
    pub fn selected_ids(&self) -> Vec<String> {
        let mut out: Vec<String> = self.selected.iter().cloned().collect();
        out.sort();
        out
    }
    pub fn in_scope(&self, item: &PhotoItem) -> bool {
        !self.explicit || self.selected.contains(&item.id)
    }
    pub fn is_checked(&self, index: usize) -> bool {
        self.items.get(index).is_some_and(|i| self.in_scope(i))
    }

    fn apply_transition(&mut self, mut req: Value) {
        req["op"] = json!("selection-transition");
        req["selected_ids"] = json!(self.selected_ids());
        req["has_explicit_selection"] = json!(self.explicit);
        if let Ok(reply) = engine::workspace_call(&req) {
            if let (Some(ids), Some(exp)) = (
                reply["selected_ids"].as_array(),
                reply["has_explicit_selection"].as_bool(),
            ) {
                self.selected = ids
                    .iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect();
                self.explicit = exp;
            }
        }
    }

    /// The check mark (or Ctrl-click): include or exclude one photo.
    pub fn toggle(&mut self, index: usize) {
        let Some(id) = self.items.get(index).map(|i| i.id.clone()) else {
            return;
        };
        if !self.explicit {
            let valid: Vec<String> = self.items.iter().map(|i| i.id.clone()).collect();
            self.apply_transition(json!({
                "action": "set_explicit",
                "valid_ids": valid,
                "ids": valid,
            }));
        }
        self.apply_transition(json!({"action": "toggle", "id": id}));
    }

    pub fn set_checked(&mut self, index: usize, on: bool) {
        if self.is_checked(index) != on {
            self.toggle(index);
        }
    }

    pub fn select_burst(&mut self, scope_ids: &[String], member_ids: &[String], selected: bool) {
        self.apply_transition(json!({
            "action": "select_burst",
            "migration_scope_ids": scope_ids,
            "member_ids": member_ids,
            "selected": selected,
        }));
    }

    pub fn set_burst_member(&mut self, scope_ids: &[String], member_id: &str, selected: bool) {
        self.apply_transition(json!({
            "action": "set_burst_member",
            "migration_scope_ids": scope_ids,
            "member_id": member_id,
            "selected": selected,
        }));
    }

    /// Select Filtered Photos: add every shown photo.
    pub fn select_visible(&mut self, base: Base) {
        let valid: Vec<String> = self.items.iter().map(|i| i.id.clone()).collect();
        let visible_ids: Vec<String> = self
            .visible(base)
            .into_iter()
            .filter_map(|i| self.items.get(i).map(|i| i.id.clone()))
            .collect();
        self.apply_transition(json!({
            "action": "select_all_visible",
            "valid_ids": valid,
            "visible_ids": visible_ids,
        }));
    }

    pub fn deselect_all(&mut self) {
        let valid: Vec<String> = self.items.iter().map(|i| i.id.clone()).collect();
        self.apply_transition(json!({
            "action": "set_explicit",
            "valid_ids": valid,
            "ids": [],
        }));
    }

    /// Restore Default Scope.
    pub fn clear_selection(&mut self) {
        self.apply_transition(json!({"action": "clear"}));
    }

    /// Selected photos not shown by the current tab, source or search.
    pub fn hidden_selected(&self, base: Base) -> usize {
        if !self.explicit {
            return 0;
        }
        let shown: HashSet<usize> = self.visible(base).into_iter().collect();
        self.items
            .iter()
            .enumerate()
            .filter(|(i, item)| self.selected.contains(&item.id) && !shown.contains(i))
            .count()
    }

    /// This run's scope, in queue order.
    #[cfg(test)]
    pub fn scope(&self) -> Vec<&PhotoItem> {
        self.items.iter().filter(|i| self.in_scope(i)).collect()
    }

    // ---- Results ------------------------------------------------------

    pub fn begin_result_scope(&mut self, scope: HashSet<String>) {
        for item in &mut self.items {
            if scope.contains(&item.id) {
                item.result_state = None;
                item.result_detail = None;
                item.result_output = None;
                item.original_delivery = None;
                item.original_export_state = None;
                item.original_export_output = None;
            }
        }
        self.result_scope = Some(scope);
        self.bump();
    }

    pub fn set_results(&mut self, scope: HashSet<String>, files: &[Value]) {
        let by_source: HashMap<&str, &Value> = files
            .iter()
            .filter_map(|f| f["source"].as_str().map(|s| (s, f)))
            .collect();
        for item in &mut self.items {
            if let Some(f) = by_source.get(item.id.as_str()) {
                if let Some(state) = f["status"].as_str().and_then(ResultState::from_status) {
                    item.result_state = Some(state);
                    item.result_detail = Some(core_field(f, "detail"));
                    item.result_output = f["output"].as_str().map(PathBuf::from);
                }
            }
        }
        self.result_scope = Some(scope);
        self.bump();
    }

    pub fn apply_original_export_files(&mut self, files: &[Value]) {
        let Ok(reply) = engine::workspace_call(&json!({
            "op": "record-original-export",
            "files": files,
        })) else {
            return;
        };
        let Some(updates) = reply["updates"].as_array() else {
            return;
        };
        // Like conversion results, look up the last update for each source.
        // One original-export result can cover every member of a group.
        let by_source: HashMap<&str, &Value> = updates
            .iter()
            .flat_map(|u| {
                u["sources"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(move |source| (source, u))
            })
            .collect();
        for item in &mut self.items {
            let Some(u) = by_source.get(item.id.as_str()) else {
                continue;
            };
            let delivery = core_field_opt(u, "original_delivery");
            let state = u["original_export_state"]
                .as_str()
                .and_then(ResultState::from_status);
            let output = u["original_export_output"].as_str().map(PathBuf::from);
            item.original_delivery = delivery;
            item.original_export_state = state;
            item.original_export_output = output;
        }
        self.bump();
    }

    pub fn result<'a>(&self, item: &'a PhotoItem) -> Option<(ResultState, &'a str)> {
        let state = item.result_state.or(item.original_export_state)?;
        let detail = item
            .result_detail
            .as_deref()
            .or(item.original_delivery.as_deref())
            .unwrap_or("");
        Some((state, detail))
    }

    pub fn has_results(&self) -> bool {
        self.result_scope.is_some()
    }

    // ---- Browsing -----------------------------------------------------

    fn in_base(&self, item: &PhotoItem, base: Base) -> bool {
        match base {
            Base::All => true,
            Base::Scope => self.in_scope(item),
            Base::Results => self
                .result_scope
                .as_ref()
                .is_none_or(|s| s.contains(&item.id)),
        }
    }
    pub fn base_count(&self, base: Base) -> usize {
        self.items.iter().filter(|i| self.in_base(i, base)).count()
    }
    fn in_tab(&self, item: &PhotoItem, tab: &Tab) -> bool {
        tab.features.iter().all(|f| f.includes(item))
            && tab.result.is_none_or(|state| {
                self.result(item).is_some_and(|(s, _)| s == state)
                    || item.original_export_state == Some(state)
            })
    }
    fn in_source(&self, item: &PhotoItem) -> bool {
        self.source
            .as_ref()
            .is_none_or(|p| item.source == *p || item.source.starts_with(p))
    }
    /// Count for one tab, over the base items (ignores search and source).
    pub fn tab_count(&self, base: Base, tab: &Tab) -> usize {
        self.items
            .iter()
            .filter(|i| self.in_base(i, base) && self.in_tab(i, tab))
            .count()
    }

    /// Indices into [`Queue::items`] that pass the base, tab, source and search.
    pub fn visible(&self, base: Base) -> Vec<usize> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                self.in_base(item, base)
                    && self.in_tab(item, &self.tab)
                    && self.in_source(item)
                    && item.matches(&self.search)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Index of the photo at `source`, if it is in the queue.
    pub fn position(&self, source: &Path) -> Option<usize> {
        self.items.iter().position(|i| i.source == source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn rows() -> Vec<Value> {
        vec![
            json!({"source":"/p/IMG_1.jpg","relative":"IMG_1.jpg","motion":true,"hdr":"SDR","manufacturer":"Google","detail":"ok","static":false,"burst":null}),
            json!({"source":"/p/HDR_2.jpg","relative":"HDR_2.jpg","motion":false,"hdr":"Ultra HDR","hdr_kind":"ultra_hdr","manufacturer":"Google","static":true,"burst":null}),
            json!({"source":"/p/b/BURST001.jpg","relative":"b/BURST001.jpg","motion":false,"hdr":"SDR","manufacturer":"三星","static":true,
                   "burst":{"supported":true,"source_format":"samsung-burst","group_id":"g1","index":1,"source_cover":true}}),
            json!({"source":"/p/b/BURST002.jpg","relative":"b/BURST002.jpg","motion":false,"hdr":"SDR","manufacturer":"荣耀","static":true,
                   "burst":{"supported":false,"reason":"帧序号重复","group_id":"g2","index":2}}),
            json!({"source":"/p/plain.jpg","relative":"plain.jpg","motion":false,"hdr":"SDR","manufacturer":"未知","static":true,"burst":null,"capture_time_missing":true,"filename_time":false}),
            json!({"relative":"no-source.jpg"}),
        ]
    }

    fn queue() -> Queue {
        let mut q = Queue::default();
        q.replace(rows(), Direction::ToApple, false);
        q
    }

    #[test]
    fn classifies_core_rows() {
        let q = queue();
        let cats: Vec<_> = q.items().iter().map(|i| i.category).collect();
        assert_eq!(
            cats,
            [
                Category::Live,
                Category::Hdr,
                Category::Burst,
                Category::Attention,
                Category::Attention
            ]
        );
        let burst = q.get(2).and_then(|i| i.burst.clone()).expect("burst facts");
        assert_eq!(burst.index, Some(1));
        assert!(burst.supported);
        assert_eq!(
            q.get(3)
                .and_then(|i| i.burst.as_ref())
                .map(|b| b.reason.as_str()),
            Some("帧序号重复")
        );
        assert_eq!(q.get(4).and_then(|i| i.capture_time_missing), Some(true));
    }

    #[test]
    fn photo_item_reads_has_cover_candidates_and_handles_legacy_rows() {
        let with_caps = PhotoItem::from_row(
            json!({"source":"/p/dual.jpg","relative":"dual.jpg","motion":true,"has_cover_candidates":true}),
            Direction::ToApple,
        )
        .unwrap();
        assert_eq!(with_caps.has_cover_candidates, Some(true));

        let without_caps = PhotoItem::from_row(
            json!({"source":"/p/single.jpg","relative":"single.jpg","motion":true,"has_cover_candidates":false}),
            Direction::ToApple,
        )
        .unwrap();
        assert_eq!(without_caps.has_cover_candidates, Some(false));

        let legacy = PhotoItem::from_row(
            json!({"source":"/p/legacy.jpg","relative":"legacy.jpg","motion":true}),
            Direction::ToApple,
        )
        .unwrap();
        assert_eq!(legacy.has_cover_candidates, None);
    }

    #[test]
    fn hdr_kind_code_wins_over_label() {
        let coded =
            json!({"source":"/a.jpg","static":true,"hdr":"renamed label","hdr_kind":"iso_hdr"});
        assert_eq!(classify(&coded, Direction::ToApple), Category::Hdr);
        let label_only = json!({"source":"/a.jpg","static":true,"hdr":"荣耀私有 HDR"});
        assert_eq!(classify(&label_only, Direction::ToApple), Category::Hdr);
        let preserved = json!({"source":"/a.jpg","static":true,"hdr_kind":"ultra_hdr_preserved"});
        assert_eq!(
            classify(&preserved, Direction::ToApple),
            Category::Attention
        );
    }

    #[test]
    fn bursts_are_not_convertible_towards_android() {
        let row = &rows()[2];
        assert_eq!(classify(row, Direction::ToAndroid), Category::Attention);
        assert_eq!(classify(row, Direction::ToApple), Category::Burst);
    }

    #[test]
    fn default_scope_is_every_photo_until_one_is_toggled() {
        let mut q = queue();
        assert!(!q.has_explicit_selection());
        assert_eq!(q.scope().len(), 5);
        q.toggle(0);
        assert!(q.has_explicit_selection());
        assert_eq!(q.selected_count(), 4);
        assert!(!q.is_checked(0));
        q.toggle(0);
        assert!(q.is_checked(0));
        q.deselect_all();
        assert!(q.scope().is_empty());
        q.clear_selection();
        assert_eq!(q.scope().len(), 5);
    }

    #[test]
    fn feature_tabs_count_and_filter() {
        let mut q = queue();
        let live = Tab::feature(Feature::Live);
        assert_eq!(q.tab_count(Base::All, &live), 1);
        assert_eq!(q.tab_count(Base::All, &Tab::feature(Feature::Hdr)), 1);
        assert_eq!(q.tab_count(Base::All, &Tab::feature(Feature::Burst)), 2);
        assert_eq!(
            q.tab_count(Base::All, &Tab::feature(Feature::MissingTime)),
            1
        );
        q.tab = Tab::feature(Feature::Burst);
        assert_eq!(q.visible(Base::All), vec![2, 3]);
        q.tab = Tab::all();
        q.set_search("  burst ");
        assert_eq!(q.visible(Base::All), vec![2, 3]);
        q.set_search("三星");
        assert_eq!(q.visible(Base::All), vec![2]);
        q.set_search("");
        q.set_source(Some(PathBuf::from("/p/b")));
        assert_eq!(q.visible(Base::All), vec![2, 3]);
    }

    #[test]
    fn filtering_does_not_change_selection() {
        let mut q = queue();
        q.tab = Tab::feature(Feature::Live);
        q.deselect_all();
        q.select_visible(Base::All);
        assert_eq!(q.selected_count(), 1);
        assert_eq!(q.hidden_selected(Base::All), 0);
        q.tab = Tab::feature(Feature::Hdr);
        assert_eq!(q.hidden_selected(Base::All), 1);
        assert_eq!(q.base_count(Base::Scope), 1);
    }

    #[test]
    fn selection_survives_rescan() {
        let mut q = queue();
        q.toggle(1);
        q.replace(rows(), Direction::ToApple, false);
        assert!(!q.is_checked(1));
        assert!(q.is_checked(0));
        assert_eq!(q.position(Path::new("/p/HDR_2.jpg")), Some(1));
    }

    #[test]
    fn result_tabs_and_original_export_updates() {
        let mut q = queue();
        q.set_results(
            ["/p/IMG_1.jpg".into(), "/p/plain.jpg".into()].into(),
            &[
                json!({"source":"/p/IMG_1.jpg","status":"converted"}),
                json!({"source":"/p/plain.jpg","status":"copied","detail":"x"}),
            ],
        );
        assert_eq!(q.base_count(Base::Results), 2);
        assert_eq!(
            q.tab_count(Base::Results, &Tab::result(ResultState::Copied)),
            1
        );
        q.tab = Tab::result(ResultState::Converted);
        assert_eq!(q.visible(Base::Results), vec![0]);

        q.apply_original_export_files(&[json!({
            "source": "/p/plain.jpg",
            "status": "resumed",
            "detail": "ok",
            "output": "/out/plain.jpg"
        })]);
        let plain = q.get(4).expect("plain");
        assert_eq!(plain.original_export_state, Some(ResultState::Copied));
        assert!(plain.original_delivery.is_some());
    }

    #[test]
    fn original_results_keep_group_members_and_last_update_per_source() {
        let mut q = queue();
        q.set_results(
            ["/p/IMG_1.jpg".into(), "/p/plain.jpg".into()].into(),
            &[json!({"source":"/p/IMG_1.jpg","status":"converted","output":"/out/live"})],
        );
        q.apply_original_export_files(&[
            json!({"source":"/p/IMG_1.jpg","sources":["/p/plain.jpg","/p/plain.jpg"],
                "status":"copied","output":"/orig/group"}),
            json!({"source":"/p/plain.jpg","status":"failed","detail":"copy failed"}),
        ]);
        let converted = q.get(0).unwrap();
        assert_eq!(q.result(converted).unwrap().0, ResultState::Converted);
        assert_eq!(
            converted.result_output.as_deref(),
            Some(Path::new("/out/live"))
        );
        assert_eq!(
            converted.original_export_output.as_deref(),
            Some(Path::new("/orig/group"))
        );
        let plain = q.get(4).unwrap();
        assert_eq!(q.result(plain).unwrap().0, ResultState::Failed);
        assert!(plain.original_export_output.is_none());
        assert!(plain
            .original_delivery
            .as_deref()
            .unwrap()
            .contains("copy failed"));
    }
}
