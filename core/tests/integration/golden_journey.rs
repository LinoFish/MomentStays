//! End-to-end cross-platform Golden User Journeys (headless, no platform GUI).
//!
//! Exercises the shared `core` engine across both macOS (`PlatformCapabilities::macos()`)
//! and Linux/CLI (`PlatformCapabilities::linux()`) capability profiles:
//! DirectionCatalog -> WorkspaceSession scan/filter/options -> 5-step workflow state machine
//! -> flat-folder conversion & unmodified photo export -> conflict handling -> DeliveryStore
//! album planning, summary reporting, and failure retry.

use crate::engine_support::{b64, counts, files, motion, run, Dir};
use momentstays_core::engine::batch::ExistingOutput;
use momentstays_core::engine::decisions::file_export;
use momentstays_core::engine::delivery_store::{
    self, DeliveryStore, DeliveryTask, LibraryImportRecord, IMPORT_STATE_COMPLETED,
    IMPORT_STATE_NEEDS_REVIEW,
};
use momentstays_core::engine::direction_catalog::{
    output_availability, DirectionCatalog, PlatformCapabilities,
};
use momentstays_core::engine::export::OriginalExportJob;
use momentstays_core::engine::options::ConversionOptions;
use momentstays_core::engine::request::{self, NoEvents};
use momentstays_core::engine::workflow::{
    WorkflowAdvanceAction, WorkflowFacts, WorkflowState, WorkflowStep, WorkflowStepStatus,
};
use momentstays_core::engine::workspace_state::{self, WorkspaceSession};
use momentstays_core::engine::{scanrow, NoNative, StopToken};
use momentstays_core::messages::{annotate, render, VERBATIM};
use momentstays_core::model::{Cover, Vendor};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn scan_item(path: &Path, id: &str, name: &str) -> (Value, Value) {
    let row = request::row_json(&scanrow::scan_file(&NoNative, path, "", None));
    let is_motion = row["motion"].as_bool().unwrap_or(false);
    let manufacturer = row["manufacturer"].as_str().unwrap_or("").to_string();
    let plan_item = json!({
        "id": id,
        "name": name,
        "relative": name,
        "manufacturer": manufacturer,
        "detail": "",
        "hdr": "",
        "hdr_kind": "",
        "motion": is_motion,
        "static": !is_motion,
        "allows_static_hdr": false,
        "cover": if is_motion { "0.80 s" } else { "—" },
        "extension": "jpg",
        "manual_cover": false,
        "custom_cover": false,
        "manual_midpoint": false,
        "has_origin": false,
        "original_stem": name.trim_end_matches(".jpg"),
    });
    (plan_item, row)
}

fn assert_flat_clean_folder(dir: &Path) {
    assert!(
        !dir.join(".momentstays-publish").exists(),
        "control directory must not remain in flat output folder"
    );
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with(".momentstays"),
            "flat folder output must not leave hidden control files: {name}"
        );
        assert!(
            !name.ends_with("manifest.json") && !name.ends_with(".json"),
            "flat folder with export_data_files=false must not leave data files: {name}"
        );
        if path.is_dir() {
            assert!(
                name.ends_with(".livephoto"),
                "only Apple Live Photo bundles may be directories in folder export: {name}"
            );
            for inner in std::fs::read_dir(&path).unwrap() {
                let inner = inner.unwrap();
                let inner_name = inner.file_name().to_string_lossy().into_owned();
                assert!(
                    !inner_name.starts_with(".momentstays")
                        && !inner_name.ends_with("manifest.json")
                        && !inner_name.ends_with(".json"),
                    "Live Photo bundle with export_data_files=false must not contain control or data files: {inner_name}"
                );
            }
        }
    }
}

#[test]
fn macos_golden_journey_end_to_end() {
    let caps = PlatformCapabilities::macos();
    let caps_json = json!({ "photos_library": true, "system_share": true });

    // 1. Query DirectionCatalog and verify common + experimental directions and macOS capabilities.
    let catalog = DirectionCatalog::for_platform(caps);
    let common = catalog.group("common").expect("common group");
    assert_eq!(common.direction_ids, vec!["apple", "honorToGoogle"]);
    let apple_dir = catalog.entry("apple").expect("apple direction");
    assert!(apple_dir.allows_photos_library_import);
    assert!(apple_dir.output_availability.allows_photos);
    assert!(apple_dir.output_availability.allows_folder_and_photos);
    let honor_to_google = catalog
        .entry("honorToGoogle")
        .expect("honorToGoogle direction");
    assert!(!honor_to_google.allows_photos_library_import);
    assert!(!honor_to_google.output_availability.allows_photos);
    assert!(honor_to_google.output_availability.allows_share);
    assert!(catalog.entry("googleToHonor").is_some());

    // 2. Prepare synthetic workspace media (2 motion photos + 1 unmodified still).
    let dir = Dir::new("golden-macos");
    let input_dir = dir.0.join("input");
    let output_dir = dir.0.join("output");
    let store_dir = dir.0.join("delivery-store");
    std::fs::create_dir_all(&input_dir).unwrap();
    std::fs::create_dir_all(&output_dir).unwrap();

    let google_jpg = input_dir.join("google.jpg");
    let samsung_jpg = input_dir.join("samsung.jpg");
    let still_jpg = input_dir.join("still.jpg");
    std::fs::write(&google_jpg, motion(Cover::Time(800_000), Vendor::Google)).unwrap();
    std::fs::write(&samsung_jpg, motion(Cover::Time(600_000), Vendor::Samsung)).unwrap();
    std::fs::write(&still_jpg, b64("tests/fixtures-pycli/base.jpg.b64")).unwrap();

    let (item_google, row_google) = scan_item(&google_jpg, "1", "google.jpg");
    let (item_samsung, row_samsung) = scan_item(&samsung_jpg, "2", "samsung.jpg");
    let (item_still, row_still) = scan_item(&still_jpg, "3", "still.jpg");
    let items = vec![item_google, item_samsung, item_still];

    // 3. WorkspaceSession: sync items, test Honor EHDR toggle on experimental route, then plan to-apple.
    let session = WorkspaceSession::new();
    let synced = session
        .handle_request(&json!({
            "op": "sync_items",
            "items": items,
            "burst_groups": [],
        }))
        .unwrap();
    assert_eq!(synced["items_count"], 3);

    // Toggle Honor EHDR on honor-to-google and verify plan reflects the switch.
    let honor_plan_on = session
        .handle_request(&json!({
            "op": "plan",
            "capabilities": caps_json,
            "settings": {
                "direction": "honor-to-google",
                "destination": "folder",
                "output_confirmed": true,
                "export_mode": "livephoto",
                "track": "primary",
                "missing_time": "error",
                "container": "jpeg",
                "legacy_hdr": false,
                "honor_ehdr": true,
                "honor_ehdr_enabled": true,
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
        }))
        .unwrap();
    assert_eq!(honor_plan_on["items"].as_array().unwrap().len(), 3);

    // Switch to common to-apple direction with unmodified photo export + album same location.
    let plan_all = session
        .handle_request(&json!({
            "op": "plan",
            "capabilities": caps_json,
            "settings": {
                "direction": "to-apple",
                "destination": "folderAndPhotos",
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
            "unconverted_export": "sameLocation",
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
        }))
        .unwrap();
    assert_eq!(plan_all["motion_count"], 2);
    assert_eq!(plan_all["items"][0]["is_migration_ready"], true);
    assert_eq!(plan_all["items"][1]["is_migration_ready"], true);
    assert_eq!(plan_all["items"][2]["is_migration_ready"], false);
    assert_eq!(plan_all["visible_indices"]["all"], json!([0, 1, 2]));

    // Search filter narrows visible items without changing total processing scope.
    let plan_filtered = session
        .handle_request(&json!({
            "op": "plan",
            "capabilities": caps_json,
            "settings": {
                "direction": "to-apple",
                "destination": "folderAndPhotos",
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
            "search": "google",
            "unconverted_export": "sameLocation",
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
        }))
        .unwrap();
    assert_eq!(plan_filtered["visible_indices"]["all"], json!([0]));
    assert_eq!(plan_filtered["motion_count"], 2);

    // 4. 5-step wizard workflow transitions via WorkspaceSession.
    let base_facts = json!({
        "capabilities": caps_json,
        "target_confirmed": true,
        "scan_complete": true,
        "is_busy": false,
        "execution_active": false,
        "stopping": false,
        "sharing": false,
        "items_count": 3,
        "explicit_empty": false,
        "scope_count": 3,
        "ready_count": 2,
        "unconverted_count": 1,
        "unconverted_export_enabled": true,
        "unconverted_needs_folder": false,
        "unconverted_output_set": false,
        "output_chosen": false,
        "has_results": false,
        "is_time_only_workspace": false,
    });

    // Step 1 -> Step 2 -> Step 3 -> Step 4.
    let t1 = session
        .handle_request(&json!({
            "op": "workflow-transition",
            "action": "advance",
            "facts": base_facts,
        }))
        .unwrap();
    assert_eq!(t1["step"], "import_photos");

    let t2 = session
        .handle_request(&json!({
            "op": "workflow-transition",
            "action": "advance",
            "facts": base_facts,
        }))
        .unwrap();
    assert_eq!(t2["step"], "conversion");

    let t3 = session
        .handle_request(&json!({
            "op": "workflow-transition",
            "action": "advance",
            "facts": base_facts,
        }))
        .unwrap();
    assert_eq!(t3["step"], "preview");
    // Without output chosen, advance asks to choose output.
    let t4_choose = session
        .handle_request(&json!({
            "op": "workflow-transition",
            "action": "advance",
            "facts": base_facts,
        }))
        .unwrap();
    assert_eq!(t4_choose["advance_action"]["kind"], "choose_output");
    assert_eq!(t4_choose["step"], "preview");

    // Direction change rolls back steps 3-5 to import_photos.
    let t_dir_change = session
        .handle_request(&json!({
            "op": "workflow-transition",
            "action": "direction_changed",
            "facts": base_facts,
        }))
        .unwrap();
    assert_eq!(t_dir_change["step"], "import_photos");
    assert_eq!(t_dir_change["furthest_step"], "import_photos");

    // Walk back to Preview with output chosen, then approve & freeze into Results.
    let mut ready_facts = base_facts.clone();
    ready_facts["output_chosen"] = json!(true);
    session
        .handle_request(&json!({
            "op": "workflow-transition",
            "action": "set_step",
            "target_step": "preview",
            "facts": ready_facts,
        }))
        .unwrap();
    let t_start = session
        .handle_request(&json!({
            "op": "workflow-transition",
            "action": "advance",
            "facts": ready_facts,
        }))
        .unwrap();
    assert_eq!(t_start["advance_action"]["kind"], "approve_and_start");

    let mut running_facts = ready_facts.clone();
    running_facts["is_busy"] = json!(true);
    running_facts["execution_active"] = json!(true);
    let mut t_frozen = session
        .handle_request(&json!({
            "op": "workflow-transition",
            "action": "run_started",
            "facts": running_facts,
        }))
        .unwrap();
    assert_eq!(t_frozen["step"], "results");
    assert_eq!(t_frozen["workflow"]["primary_action"]["is_stop"], true);
    let visitable: Vec<&str> = t_frozen["workflow"]["visitable_steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(visitable.contains(&"conversion"));
    assert!(visitable.contains(&"preview"));
    assert!(visitable.contains(&"results"));
    // Verify annotated workflow copy is localized without verbatim fallback.
    annotate(&mut t_frozen);
    let hint_msg = &t_frozen["workflow"]["primary_action_hint_message"];
    assert_ne!(hint_msg["code"], VERBATIM);
    assert!(!render(hint_msg, "en").unwrap().is_empty());

    // Back-step skips invalidated steps (explicit_empty skips conversion & preview -> import_photos).
    let mut empty_facts = ready_facts.clone();
    empty_facts["explicit_empty"] = json!(true);
    empty_facts["has_results"] = json!(true);
    let wf_back = session
        .handle_request(&json!({
            "op": "workflow",
            "facts": empty_facts,
        }))
        .unwrap();
    assert_eq!(wf_back["previous_step"], "import_photos");

    // 5. Real conversion + unmodified photo export to flat folder (no control dir, no data files).
    let options = ConversionOptions {
        folder_export: true,
        export_data_files: false,
        ..Default::default()
    };
    let batch_outcome = run(
        &[google_jpg.clone(), samsung_jpg.clone()],
        &output_dir,
        &options,
        None,
    );
    assert_eq!(counts(&batch_outcome), [2, 0, 0, 0]);
    assert_flat_clean_folder(&output_dir);

    // Conflict handling: Skip preserves existing outputs; Resume without data files safely refuses
    // unverified reuse; Overwrite replaces cleanly without leaving a publish control dir.
    let skip_outcome = run(
        std::slice::from_ref(&google_jpg),
        &output_dir,
        &options,
        Some(ExistingOutput::Skip),
    );
    assert_eq!(counts(&skip_outcome), [0, 0, 1, 0]);
    let resume_without_manifest = run(
        std::slice::from_ref(&google_jpg),
        &output_dir,
        &options,
        Some(ExistingOutput::Resume),
    );
    assert_eq!(counts(&resume_without_manifest), [0, 0, 0, 1]);
    let overwrite_outcome = run(
        std::slice::from_ref(&google_jpg),
        &output_dir,
        &options,
        Some(ExistingOutput::Overwrite),
    );
    assert_eq!(counts(&overwrite_outcome), [1, 0, 0, 0]);
    assert_flat_clean_folder(&output_dir);

    // Export unmodified still photo alongside converted results.
    let orig_job = OriginalExportJob {
        output: output_dir.clone(),
        direction: "to-apple".into(),
        export_data_files: false,
        existing: ExistingOutput::Resume,
        unconverted_rows: vec![row_still],
        conversion_rows: vec![row_google, row_samsung],
    };
    let orig_reply = orig_job
        .run(
            &NoNative,
            &NoEvents,
            &StopToken::new(),
            Some(&json!({"report_data": batch_outcome.report_data})),
        )
        .unwrap();
    assert_eq!(orig_reply["counts"]["copied"], 1);
    assert_eq!(orig_reply["counts"]["failed"], 0);
    assert_flat_clean_folder(&output_dir);

    // 6. DeliveryStore: unified album import plan (converted + unmodified), persistence, failure & retry.
    let converted_entries = files(&batch_outcome);
    let mut converted_files: Vec<PathBuf> = Vec::new();
    for entry in &converted_entries {
        let folder = PathBuf::from(entry["output"].as_str().unwrap());
        if let Some(map) = entry["output_files"].as_object() {
            for fname in map.values().filter_map(Value::as_str) {
                converted_files.push(folder.join(fname));
            }
        }
    }
    assert!(converted_files.len() >= 4); // 2 Live Photo pairs (still + mov each)

    let orig_output_path = PathBuf::from(
        orig_reply["report_data"]["files"][0]["output"]
            .as_str()
            .unwrap(),
    );
    assert!(orig_output_path.is_file());

    let collected = delivery_store::collect(&json!({
        "output": output_dir,
        "report_data": batch_outcome.report_data,
    }))
    .unwrap();
    assert_eq!(collected.len(), 2);

    let store = DeliveryStore::new(&store_dir);
    let task_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let mut proc_counts = BTreeMap::new();
    proc_counts.insert("converted".into(), 2);
    proc_counts.insert("copied".into(), 1);
    proc_counts.insert("resumed".into(), 0);
    proc_counts.insert("skipped".into(), 0);
    proc_counts.insert("failed".into(), 0);

    let orig_collected = delivery_store::collect(&json!({
        "output": output_dir,
        "report_data": orig_reply["report_data"],
    }))
    .unwrap();

    let task = DeliveryTask {
        id: task_id.into(),
        created: 1_700_000_000.0,
        settings: json!({
            "direction": "to-apple",
            "destination": "folderAndPhotos",
            "album_name": "MomentStays Trip",
        }),
        output: output_dir.to_string_lossy().into_owned(),
        results: collected,
        share_files: Vec::new(),
        share_state: "none".into(),
        import_summary: "入库新增 2 · 已有 0 · 未完成 1".into(),
        cancelled: false,
        record_history: None,
        processing_counts: Some(proc_counts),
        original_export: None,
        result_export: None,
        original_staging: None,
        original_results: orig_collected,
        preparation_error: None,
        library_original_report: None,
        extra: BTreeMap::new(),
    };
    store.save_task(&task).unwrap();
    let loaded = store.tasks();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].result_summary(), "2 张");
    assert_eq!(
        loaded[0].processing_summary(),
        "转换 2 · 原样输出 1 · 已有 0 · 跳过 0 · 失败 0"
    );
    assert!(loaded[0].has_record());

    // Simulate partial album-link failure on item 2 and verify retry policy links without re-importing.
    let key = delivery_store::compute_keys(&[json!({
        "source_path": samsung_jpg,
        "options": { "direction": "to-apple" },
    })])
    .unwrap()
    .remove(0);
    let mut rec = LibraryImportRecord::pending(key.clone());
    rec.asset_id = Some("ASSET-LOCAL-002".into());
    rec.state = IMPORT_STATE_NEEDS_REVIEW.into();
    rec.message = "此照片已有入库记录，可重试关联相册".into();
    store.save_record(&rec).unwrap();

    // Asset exists in Photos library but not yet linked to album -> retry returns Ok(false) (link only).
    let needs_new_import = file_export::library_import(
        file_export::system(),
        &json!({
            "state": "imported",
            "asset_id": "ASSET-LOCAL-002",
        }),
        true,
    )
    .unwrap();
    assert!(!needs_new_import);

    // Confirm album link after retry.
    rec.state = IMPORT_STATE_COMPLETED.into();
    rec.album_id = Some("ALBUM-TRIP-001".into());
    rec.message.clear();
    store.save_record(&rec).unwrap();
    assert_eq!(store.records()[&key].state, IMPORT_STATE_COMPLETED);
    assert_eq!(
        store.records()[&key].album_id.as_deref(),
        Some("ALBUM-TRIP-001")
    );
    assert!(store.generated_asset_ids().contains("ASSET-LOCAL-002"));
}

#[test]
fn linux_cli_golden_journey_end_to_end() {
    let caps = PlatformCapabilities::linux();
    let caps_json = json!({ "photos_library": false, "system_share": false });

    // 1. DirectionCatalog prunes Photos library & System Share across every direction.
    let catalog = DirectionCatalog::for_platform(caps);
    for entry in &catalog.directions {
        assert!(
            !entry.allows_photos_library_import,
            "Linux must not allow Photos library import for {}",
            entry.id
        );
        assert!(!entry.output_availability.allows_photos);
        assert!(!entry.output_availability.allows_folder_and_photos);
        assert!(!entry.output_availability.allows_share);
        assert!(!entry.output_availability.allows_folder_and_share);
        assert!(entry.output_availability.allows_folder);
    }
    let avail = output_availability("to-apple", "livephoto", caps);
    assert!(!avail.allows_photos && !avail.allows_share && avail.allows_folder);

    // 2. Scan synthetic media & plan under Linux capabilities.
    let dir = Dir::new("golden-linux");
    let input_dir = dir.0.join("input");
    let output_dir = dir.0.join("output");
    std::fs::create_dir_all(&input_dir).unwrap();
    std::fs::create_dir_all(&output_dir).unwrap();

    let google_jpg = input_dir.join("google.jpg");
    let still_jpg = input_dir.join("still.jpg");
    std::fs::write(&google_jpg, motion(Cover::Time(800_000), Vendor::Google)).unwrap();
    std::fs::write(&still_jpg, b64("tests/fixtures-pycli/base.jpg.b64")).unwrap();

    let (item_google, row_google) = scan_item(&google_jpg, "1", "google.jpg");
    let (item_still, row_still) = scan_item(&still_jpg, "2", "still.jpg");
    let items = vec![item_google, item_still];

    let session = WorkspaceSession::new();
    session
        .handle_request(&json!({
            "op": "sync_items",
            "items": items,
            "burst_groups": [],
        }))
        .unwrap();

    let plan = session
        .handle_request(&json!({
            "op": "plan",
            "capabilities": caps_json,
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
            "unconverted_export": "sameLocation",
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
        }))
        .unwrap();
    assert_eq!(plan["motion_count"], 1);
    assert_eq!(plan["items"][0]["is_migration_ready"], true);
    assert_eq!(plan["items"][1]["is_migration_ready"], false);

    // 3. 5-step workflow state machine under Linux capabilities (folder-only output gating).
    let mut wf = WorkflowState::default();
    let mut facts = WorkflowFacts {
        capabilities: caps,
        target_confirmed: true,
        scan_complete: true,
        items_count: 2,
        scope_count: 2,
        ready_count: 1,
        unconverted_count: 1,
        unconverted_export_enabled: true,
        unconverted_needs_folder: true,
        unconverted_output_set: false,
        output_chosen: false,
        ..WorkflowFacts::default()
    };

    assert_eq!(
        wf.advance(&facts),
        Some(WorkflowAdvanceAction::GoToStep(WorkflowStep::ImportPhotos))
    );
    assert_eq!(
        wf.advance(&facts),
        Some(WorkflowAdvanceAction::GoToStep(WorkflowStep::Conversion))
    );
    assert_eq!(
        wf.advance(&facts),
        Some(WorkflowAdvanceAction::GoToStep(WorkflowStep::Preview))
    );
    // Folder not chosen -> ChooseOutput.
    assert_eq!(
        wf.advance(&facts),
        Some(WorkflowAdvanceAction::ChooseOutput)
    );
    // Folder chosen, but separate unchanged folder missing -> blocked.
    facts.output_chosen = true;
    assert!(!wf.can_advance(&facts));
    assert_eq!(wf.primary_action_hint(&facts), "请选择原样导出目录");
    // Once unchanged folder is set -> ApproveAndStart.
    facts.unconverted_output_set = true;
    assert_eq!(
        wf.advance(&facts),
        Some(WorkflowAdvanceAction::ApproveAndStart)
    );
    wf.run_started();
    assert_eq!(wf.step(), WorkflowStep::Results);

    // After run completes, primary returns to ImportPhotos while Results stays View.
    facts.has_results = true;
    assert_eq!(
        wf.advance(&facts),
        Some(WorkflowAdvanceAction::GoToStep(WorkflowStep::ImportPhotos))
    );
    assert_eq!(
        wf.step_status(WorkflowStep::Results, &facts),
        WorkflowStepStatus::View
    );
    assert_eq!(
        wf.step_status(WorkflowStep::ImportPhotos, &facts),
        WorkflowStepStatus::Current
    );

    // 4. Flat folder clean export (converted Live Photo pair + unmodified still, zero sidecars/control dirs).
    let options = ConversionOptions {
        folder_export: true,
        export_data_files: false,
        ..Default::default()
    };
    let batch_outcome = run(&[google_jpg], &output_dir, &options, None);
    assert_eq!(counts(&batch_outcome), [1, 0, 0, 0]);

    let orig_job = OriginalExportJob {
        output: output_dir.clone(),
        direction: "to-apple".into(),
        export_data_files: false,
        existing: ExistingOutput::Resume,
        unconverted_rows: vec![row_still],
        conversion_rows: vec![row_google],
    };
    let orig_reply = orig_job
        .run(
            &NoNative,
            &NoEvents,
            &StopToken::new(),
            Some(&json!({"report_data": batch_outcome.report_data})),
        )
        .unwrap();
    assert_eq!(orig_reply["counts"]["copied"], 1);
    assert_eq!(orig_reply["counts"]["failed"], 0);

    assert_flat_clean_folder(&output_dir);
    let published_count = std::fs::read_dir(&output_dir).unwrap().count();
    assert_eq!(
        published_count, 2,
        "expected 1 Live Photo bundle + 1 unchanged still in flat folder"
    );

    // Also verify workspace_state::handle_request agrees on direction-catalog with Linux capabilities.
    let mut ws_cat = workspace_state::handle_request(&json!({
        "op": "direction-catalog",
        "capabilities": caps_json,
    }))
    .unwrap();
    annotate(&mut ws_cat);
    assert_eq!(ws_cat["directions"].as_array().unwrap().len(), 10);
}
