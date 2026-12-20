use momentstays_core::engine::cabi::{
    ms_delivery_store_call, ms_stop_cancel, ms_stop_free, ms_stop_new,
};
use momentstays_core::engine::hash_file;
use momentstays_core::ffi::{ms_core_bytes, ms_core_free};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "momentstays-cabi-delivery-{name}-{}-{}",
        std::process::id(),
        TEST_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn call_cabi(req: &Value, token: *const momentstays_core::engine::StopToken) -> Value {
    let bytes = serde_json::to_vec(req).unwrap();
    let resp = unsafe { ms_delivery_store_call(bytes.as_ptr(), bytes.len(), token) };
    assert!(!resp.is_null());
    let mut len = 0usize;
    let ptr = unsafe { ms_core_bytes(resp, 0, &mut len) };
    assert!(!ptr.is_null());
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    let value: Value = serde_json::from_slice(slice).unwrap();
    unsafe { ms_core_free(resp) };
    value
}

#[test]
fn cabi_handles_invalid_and_empty_inputs_safely() {
    let resp = unsafe { ms_delivery_store_call(std::ptr::null(), 0, std::ptr::null()) };
    assert!(!resp.is_null());
    let mut len = 0usize;
    let ptr = unsafe { ms_core_bytes(resp, 0, &mut len) };
    let v: Value = serde_json::from_slice(unsafe { std::slice::from_raw_parts(ptr, len) }).unwrap();
    unsafe { ms_core_free(resp) };
    assert!(v["error"].is_string());

    let bad = b"not-json";
    let resp2 = unsafe { ms_delivery_store_call(bad.as_ptr(), bad.len(), std::ptr::null()) };
    let ptr2 = unsafe { ms_core_bytes(resp2, 0, &mut len) };
    let v2: Value =
        serde_json::from_slice(unsafe { std::slice::from_raw_parts(ptr2, len) }).unwrap();
    unsafe { ms_core_free(resp2) };
    assert!(v2["error"].is_string());
}

#[test]
fn cabi_task_persistence_legacy_compat_and_cleanup() {
    let root = temp_dir("tasks");
    let _cleanup = Cleanup(root.clone());
    let history = root.join("history");
    let history_str = history.to_string_lossy().into_owned();

    // Reading empty store does not create directories.
    let empty = call_cabi(
        &json!({"action": "tasks", "root": history_str}),
        std::ptr::null(),
    );
    assert_eq!(empty["tasks"].as_array().unwrap().len(), 0);
    assert!(!history.exists());

    // Save two tasks and verify descending created order.
    let id1 = "11111111-1111-4111-8111-111111111111";
    let id2 = "22222222-2222-4222-8222-222222222222";
    let user_out = root.join("user-out");
    std::fs::create_dir_all(&user_out).unwrap();
    let keep = user_out.join("keep.jpg");
    std::fs::write(&keep, b"user-data").unwrap();

    let task1 = json!({
        "id": id1,
        "created": 100.0,
        "settings": { "direction": "to-apple" },
        "output": user_out.to_string_lossy(),
        "results": []
    });
    let task2 = json!({
        "id": id2,
        "created": 200.0,
        "settings": { "direction": "to-android" },
        "output": user_out.to_string_lossy(),
        "results": [{
            "source": keep.to_string_lossy(),
            "folder": user_out.to_string_lossy(),
            "files": [keep.to_string_lossy()],
            "key": "k-1",
            "hashes": { keep.to_string_lossy().into_owned(): hash_file(&keep).unwrap() }
        }],
        "processingCounts": { "converted": 1, "copied": 2, "resumed": 0, "skipped": 3, "failed": 0 }
    });
    assert_eq!(
        call_cabi(
            &json!({"action": "save-task", "root": history_str, "task": task1}),
            std::ptr::null()
        )["ok"],
        json!(true)
    );
    assert_eq!(
        call_cabi(
            &json!({"action": "save-task", "root": history_str, "task": task2}),
            std::ptr::null()
        )["ok"],
        json!(true)
    );

    let view = call_cabi(
        &json!({"action": "task-view", "task": task2}),
        std::ptr::null(),
    );
    assert_eq!(view["result_summary"], json!("1 张"));
    assert_eq!(
        view["processing_summary"],
        json!("转换 1 · 原样输出 2 · 已有 0 · 跳过 3 · 失败 0")
    );
    assert_eq!(view["can_share"], json!(true));
    assert_eq!(view["has_record"], json!(true));

    // Legacy task.json with minimal fields.
    let id3 = "33333333-3333-4333-8333-333333333333";
    let legacy_dir = history.join("Tasks").join(id3);
    std::fs::create_dir_all(&legacy_dir).unwrap();
    std::fs::write(
        legacy_dir.join("task.json"),
        serde_json::to_vec(&json!({
            "id": id3,
            "created": 300.0,
            "settings": { "direction": "to-apple" },
            "output": "/legacy"
        }))
        .unwrap(),
    )
    .unwrap();

    let listed = call_cabi(
        &json!({"action": "tasks", "root": history_str}),
        std::ptr::null(),
    );
    let tasks = listed["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 3);
    assert_eq!(tasks[0]["id"], json!(id3));
    assert_eq!(tasks[1]["id"], json!(id2));
    assert_eq!(tasks[2]["id"], json!(id1));

    // Active task removal fails; traversal ID fails; inactive removal succeeds without deleting user output.
    let err_active = call_cabi(
        &json!({"action": "remove-task", "root": history_str, "task_id": id2, "active": [id2]}),
        std::ptr::null(),
    );
    assert!(err_active["error"].is_string());

    let err_traversal = call_cabi(
        &json!({"action": "remove-task", "root": history_str, "task_id": "../escape", "active": []}),
        std::ptr::null(),
    );
    assert!(err_traversal["error"].is_string());

    let removed = call_cabi(
        &json!({"action": "remove-task", "root": history_str, "task_id": id2, "active": []}),
        std::ptr::null(),
    );
    assert_eq!(removed["ok"], json!(true));
    assert!(!history.join("Tasks").join(id2).exists());
    assert!(keep.exists());
}

#[test]
fn cabi_import_state_machine_dedup_and_inspection() {
    let root = temp_dir("imports");
    let _cleanup = Cleanup(root.clone());
    let root_str = root.to_string_lossy().into_owned();

    let rec = call_cabi(
        &json!({"action": "import-transition", "event": "pending", "key": "k1"}),
        std::ptr::null(),
    )["record"]
        .clone();
    assert_eq!(rec["state"], json!("pending"));

    let submitting = call_cabi(
        &json!({"action": "import-transition", "event": "submitting", "record": rec, "asset_id": "A-1"}),
        std::ptr::null(),
    )["record"]
        .clone();
    assert_eq!(submitting["state"], json!("submitting"));
    assert_eq!(submitting["assetID"], json!("A-1"));

    let failed = call_cabi(
        &json!({"action": "import-transition", "event": "submission-failed", "record": submitting, "message": "oops"}),
        std::ptr::null(),
    )["record"]
        .clone();
    assert_eq!(failed["state"], json!("pending"));
    assert!(failed.get("assetID").is_none());

    let created = call_cabi(
        &json!({"action": "import-transition", "event": "created", "record": submitting}),
        std::ptr::null(),
    )["record"]
        .clone();
    let completed = call_cabi(
        &json!({"action": "import-transition", "event": "completed", "record": created, "album_id": "ALB-1", "message": ""}),
        std::ptr::null(),
    )["record"]
        .clone();
    assert_eq!(completed["state"], json!("completed"));
    assert_eq!(completed["albumID"], json!("ALB-1"));

    assert_eq!(
        call_cabi(
            &json!({"action": "save-record", "root": root_str, "record": completed}),
            std::ptr::null()
        )["ok"],
        json!(true)
    );
    let ids = call_cabi(
        &json!({"action": "generated-asset-ids", "root": root_str}),
        std::ptr::null(),
    );
    assert_eq!(ids["ids"], json!(["A-1"]));

    // Inspection versions isolate scopes.
    assert_eq!(
        call_cabi(
            &json!({"action": "inspected", "root": root_str, "id": "P1", "version": "v2", "scope": "s1"}),
            std::ptr::null()
        )["ok"],
        json!(true)
    );
    assert_eq!(
        call_cabi(
            &json!({"action": "inspection-version", "root": root_str, "id": "P1", "scope": "s1"}),
            std::ptr::null(),
        )["version"],
        json!("v2")
    );
    assert!(call_cabi(
        &json!({"action": "inspection-version", "root": root_str, "id": "P1", "scope": "s2"}),
        std::ptr::null(),
    )["version"]
        .is_null());

    // Corrupt imports.json blocks further writes.
    std::fs::write(root.join("imports.json"), b"{broken").unwrap();
    assert!(call_cabi(
        &json!({"action": "validate-imports", "root": root_str}),
        std::ptr::null()
    )["error"]
        .is_string());
    assert!(call_cabi(
        &json!({"action": "save-record", "root": root_str, "record": completed}),
        std::ptr::null()
    )["error"]
        .is_string());
}

#[test]
fn cabi_collect_and_stage_share_with_stop_token() {
    let root = temp_dir("collect-share");
    let _cleanup = Cleanup(root.clone());
    let out = root.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let still = out.join("IMG_1.jpg");
    let movie = out.join("IMG_1.mov");
    let cand = out.join("candidate.jpg");
    std::fs::write(&still, b"still-bytes").unwrap();
    std::fs::write(&movie, b"movie-bytes").unwrap();
    std::fs::write(&cand, b"cand-bytes").unwrap();

    let collected = call_cabi(
        &json!({
            "action": "collect",
            "report_data": {
                "files": [{
                    "status": "converted",
                    "source": still.to_string_lossy(),
                    "output": out.to_string_lossy(),
                    "output_files": {
                        "still": "IMG_1.jpg",
                        "video": "IMG_1.mov",
                        "candidate_0": "candidate.jpg"
                    }
                }]
            },
            "counts": { "converted": 1 },
            "cancelled": false,
            "settings": {
                "direction": "to-apple",
                "container": "jpeg",
                "export_mode": "livephoto+candidates",
                "output_mode": "livephoto+candidates",
                "options": {
                    "legacy_hdr": "preserve",
                    "missing_time": "error",
                    "time_domain": "auto",
                    "video_track": "primary",
                    "output_mode": "livephoto+candidates",
                    "repair_auxiliary_duration": false,
                    "export_data_files": true
                }
            },
            "origins": {}
        }),
        std::ptr::null(),
    );
    let results = collected["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["files"].as_array().unwrap().len(), 2);
    assert_eq!(results[1]["files"].as_array().unwrap().len(), 1);
    assert_ne!(results[0]["key"], results[1]["key"]);

    // Verify file via C ABI.
    assert_eq!(
        call_cabi(
            &json!({"action": "verify-file", "file": results[0]}),
            std::ptr::null()
        )["ok"],
        json!(true)
    );

    // Stage share with active StopToken succeeds, cancelled StopToken fails.
    let task_id = "44444444-4444-4444-8444-444444444444";
    let task = json!({
        "id": task_id,
        "created": 500.0,
        "settings": { "direction": "to-android" },
        "output": out.to_string_lossy(),
        "results": [results[1].clone()]
    });
    let history_str = root.join("history").to_string_lossy().into_owned();

    let token = ms_stop_new();
    let staged = call_cabi(
        &json!({"action": "stage-share", "root": history_str, "task": task}),
        token,
    );
    let files = staged["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert!(Path::new(files[0].as_str().unwrap()).exists());

    unsafe { ms_stop_cancel(token) };
    let stopped = call_cabi(
        &json!({"action": "stage-share", "root": history_str, "task": task}),
        token,
    );
    assert!(stopped["error"].is_string());
    unsafe { ms_stop_free(token) };
}
