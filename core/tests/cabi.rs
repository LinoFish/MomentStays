//! C ABI tests for workspace / session / delivery-store JSON entrypoints.

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ms-cabi-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn c_abi_workspace_call_roundtrip() {
    let req = serde_json::json!({
        "op": "start-preflight",
        "messages": true,
        "can_start": true,
        "is_preview": false,
        "manual_prompt_presented": false,
        "manual_preparation": false,
        "burst_approved": false,
        "has_selected_burst_groups": false,
        "queue_scope": "ready",
        "has_manual_items": true
    })
    .to_string();
    let resp =
        unsafe { momentstays_core::engine::cabi::ms_workspace_call(req.as_ptr(), req.len()) };
    assert!(!resp.is_null());
    let mut len = 0usize;
    let ptr = unsafe { momentstays_core::ffi::ms_core_bytes(resp, 0, &mut len) };
    assert!(!ptr.is_null() && len > 0);
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    let v: serde_json::Value = serde_json::from_slice(slice).unwrap();
    unsafe { momentstays_core::ffi::ms_core_free(resp) };
    assert_eq!(v["decision"], "manual_prompt");
    assert_eq!(v["follows_results"], true);
    assert_eq!(v["next_queue_scope"], "manual");
}

#[test]
fn c_abi_workspace_session_roundtrip() {
    use momentstays_core::engine::cabi::{
        ms_workspace_session_call, ms_workspace_session_free, ms_workspace_session_new,
    };
    use momentstays_core::ffi::{ms_core_bytes, ms_core_free};

    let call = |session, payload: serde_json::Value| -> serde_json::Value {
        let req = payload.to_string();
        let resp = unsafe { ms_workspace_session_call(session, req.as_ptr(), req.len()) };
        assert!(!resp.is_null());
        let mut len = 0usize;
        let ptr = unsafe { ms_core_bytes(resp, 0, &mut len) };
        assert!(!ptr.is_null() && len > 0);
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        let v: serde_json::Value = serde_json::from_slice(slice).unwrap();
        unsafe { ms_core_free(resp) };
        v
    };

    let session = ms_workspace_session_new();
    assert!(!session.is_null());

    let sync = call(
        session,
        serde_json::json!({
            "op": "sync_items",
            "items": [{
                "id": "/a/p1.jpg",
                "name": "p1.jpg",
                "relative": "p1.jpg",
                "manufacturer": "Google",
                "detail": "",
                "hdr": "SDR",
                "hdr_kind": "sdr",
                "motion": true,
                "static": false,
                "allows_static_hdr": true,
                "cover": "0.4s",
                "extension": "jpg",
                "has_origin": false,
                "original_stem": "p1",
            }],
            "burst_groups": [],
        }),
    );
    assert_eq!(sync["ok"], true);
    assert_eq!(sync["items_count"], 1);

    let full = call(
        session,
        serde_json::json!({
            "op": "plan",
            "messages": true,
            "diff_items": true,
            "settings": { "direction": "to-apple", "destination": "folder", "output_confirmed": true },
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
            "manual_cover_ids": [],
            "custom_cover_ids": [],
            "manual_midpoint_ids": [],
        }),
    );
    assert_eq!(full["items_mode"], "full");
    assert_eq!(full["motion_count"], 1);

    let delta = call(
        session,
        serde_json::json!({
            "op": "plan",
            "messages": true,
            "diff_items": true,
            "settings": { "direction": "to-apple", "destination": "folder", "output_confirmed": true },
            "burst_choices": {},
            "selected_ids": [],
            "has_explicit_selection": false,
            "queue_scope": "ready",
            "feature_filters": [],
            "search": "nonexistent",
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
            "manual_cover_ids": [],
            "custom_cover_ids": [],
            "manual_midpoint_ids": [],
        }),
    );
    assert_eq!(delta["items_mode"], "delta");
    assert!(delta["changed_items"].as_array().unwrap().is_empty());
    assert!(delta["visible_indices"]["all"]
        .as_array()
        .unwrap()
        .is_empty());

    unsafe { ms_workspace_session_free(session) };
}

#[test]
fn c_abi_delivery_store_batch_roundtrip() {
    use momentstays_core::engine::cabi::ms_delivery_store_call;
    use momentstays_core::ffi::{ms_core_bytes, ms_core_free};

    let root = tmp("delivery-batch");
    let _ = std::fs::remove_dir_all(&root);
    let call = |payload: serde_json::Value| -> serde_json::Value {
        let req = payload.to_string();
        let resp = unsafe { ms_delivery_store_call(req.as_ptr(), req.len(), std::ptr::null()) };
        assert!(!resp.is_null());
        let mut len = 0usize;
        let ptr = unsafe { ms_core_bytes(resp, 0, &mut len) };
        assert!(!ptr.is_null() && len > 0);
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        let v: serde_json::Value = serde_json::from_slice(slice).unwrap();
        unsafe { ms_core_free(resp) };
        v
    };

    let resp = call(serde_json::json!({
        "action": "inspected-batch",
        "root": root.to_string_lossy(),
        "scope": "album|to-apple|original",
        "entries": [
            { "id": "a1", "version": "v1" },
            { "id": "a2", "version": "v2" }
        ]
    }));
    assert_eq!(resp["ok"], true);

    let ver = call(serde_json::json!({
        "action": "inspection-version",
        "root": root.to_string_lossy(),
        "scope": "album|to-apple|original",
        "id": "a2"
    }));
    assert_eq!(ver["version"], "v2");
    for scope in ["album|to-apple|original", "other"] {
        let batch = call(serde_json::json!({
            "action": "inspection-versions", "root": root.to_string_lossy(),
            "scope": scope, "ids": ["a1", "a2", "missing", "a1"]
        }));
        let expected = if scope == "other" {
            serde_json::json!({})
        } else {
            serde_json::json!({"a1":"v1","a2":"v2"})
        };
        assert_eq!(batch["versions"], expected);
    }

    let batch_rec = call(serde_json::json!({
        "action": "save-records-batch",
        "root": root.to_string_lossy(),
        "records": [
            { "key": "k1", "assetID": "id1", "albumID": "alb", "state": "completed", "message": "" },
            { "key": "k2", "assetID": "id2", "albumID": "alb", "state": "completed", "message": "" }
        ]
    }));
    assert_eq!(batch_rec["ok"], true);

    let recs = call(serde_json::json!({
        "action": "records",
        "root": root.to_string_lossy()
    }));
    assert_eq!(recs["records"]["k1"]["state"], "completed");
    assert_eq!(recs["records"]["k2"]["state"], "completed");

    let _ = std::fs::remove_dir_all(&root);
}
